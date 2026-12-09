use alsvith_local::session::{RequestStatus, TurnReceipt};
use anyhow::Result;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        picker::{Choice, Kind, Selection},
        state::{SaveState, first_line},
    },
};

use super::{Controller, Page, Update};

impl Controller {
    pub(super) fn refresh_queue_picker(&mut self, session: Uuid) {
        if self.current != session
            || !matches!(self.page.as_ref(), Some(Page::Pick(picker)) if picker.kind == Kind::Queue)
        {
            return;
        }
        let view = self.session();
        let store = view.engine.store.clone();
        let opened = view.opened;
        let mut actions = Vec::new();
        if let SaveState::Retry(draft) = &view.queue.save {
            actions.push(Choice {
                primary: "Retry saving request".into(),
                detail: first_line(&draft.invocation.prompt),
                select: Selection::RetrySave,
            });
        }
        let request = self.next_request();
        let Some(Page::Pick(picker)) = self.page.as_mut() else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let result = async {
                let requests = if opened {
                    store.requests(session).await?
                } else {
                    Vec::new()
                };
                if let Some(head) = requests
                    .iter()
                    .find(|receipt| receipt.status == RequestStatus::Queued)
                {
                    actions.push(Choice {
                        primary: "Run queued requests".into(),
                        detail: request_target(head),
                        select: Selection::RunQueue,
                    });
                }
                let latest = requests
                    .iter()
                    .filter_map(|receipt| receipt.last_sequence)
                    .max();
                if let Some(interrupted) = requests.iter().find(|receipt| {
                    receipt.status == RequestStatus::Interrupted
                        && !receipt.cancel_requested
                        && (receipt.last_sequence.is_none() || receipt.last_sequence == latest)
                }) {
                    actions.push(Choice {
                        primary: "Recover interrupted turn".into(),
                        detail: format!(
                            "{} · {}",
                            request_target(interrupted),
                            safe_text(&interrupted.prompt_preview),
                        ),
                        select: Selection::RecoverRequest(interrupted.clone()),
                    });
                }
                actions.extend(requests.into_iter().map(|receipt| Choice {
                    primary: safe_text(&receipt.prompt_preview),
                    detail: format!("{} · {}", receipt.status_label(), request_target(&receipt)),
                    select: Selection::Request(receipt),
                }));
                Ok(actions)
            }
            .await;
            let _ = tx.send(Update::Choices(request, result, false));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn withdraw_request(&mut self, request: Uuid) {
        let session = self.current;
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = async {
                engine.store.cancel_queued(request).await?;
                engine.queued_count(session).await
            }
            .await;
            let _ = tx.send(Update::Withdrawn(session, result));
        });
    }

    pub(super) fn withdrawn(&mut self, session: Uuid, result: Result<u32>) {
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        match result {
            Ok(pending) => {
                view.queue.pending = pending;
                view.notice = "Request withdrawn".into();
                self.refresh_queue_picker(session);
            }
            Err(error) => {
                view.notice = safe_text(&format!("Could not withdraw request · {error:#}"));
                if session == self.current
                    && matches!(&self.page, Some(Page::Pick(picker)) if picker.kind == Kind::Queue)
                {
                    self.dismiss();
                }
            }
        }
    }

    pub(super) fn inspect_request(&mut self, receipt: &TurnReceipt) {
        let mut detail = format!(
            "{} · {}\n\n{}\n\nRequest {}\nSession {}",
            receipt.status_label(),
            request_target(receipt),
            safe_text(&receipt.prompt_preview),
            receipt.request_id,
            receipt.session_id,
        );
        if let Some(explanation) = &receipt.detail {
            detail.push_str(&format!("\n\n{}", safe_text(explanation)));
        }
        self.set_page(Some(Page::Detail {
            title: "Request".into(),
            body: detail,
            scroll: 0,
            diff: false,
        }));
    }
}

fn request_target(receipt: &TurnReceipt) -> String {
    match &receipt.agent {
        Some(agent) => format!("agent {agent} · profile {}", receipt.profile),
        None => format!("profile {}", receipt.profile),
    }
}
