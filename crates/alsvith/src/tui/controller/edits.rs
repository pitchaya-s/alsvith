mod operation;

use alsvith_local::{
    store::{EditState, SavedEdit},
    workspace::RestoreTarget,
};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::{
        picker::{Choice, Kind, Selection},
        view::Overlay,
    },
};

use super::{Controller, Modal, Page, PaintedReview, Update};

pub(super) use operation::{OperationPreview, RestoreCompletion, RestoreOperation};

const EDIT_LIMIT: u32 = 100;

pub(super) struct RestorePage {
    pub request: u64,
    pub scroll: usize,
    state: RestoreState,
}

enum RestoreState {
    Loading,
    Review {
        preview: Box<OperationPreview>,
        summary: String,
        cancel: Option<CancellationToken>,
    },
    Stopped(String),
}

impl RestorePage {
    pub(super) fn shows_review(&self) -> bool {
        matches!(self.state, RestoreState::Review { .. })
    }

    pub(super) fn ready(&self) -> bool {
        matches!(self.state, RestoreState::Review { cancel: None, .. })
    }

    pub(super) fn applying(&self) -> bool {
        matches!(
            self.state,
            RestoreState::Review {
                cancel: Some(_),
                ..
            }
        )
    }

    pub(super) fn overlay(&self) -> Overlay<'_> {
        match &self.state {
            RestoreState::Review {
                preview,
                summary,
                cancel,
            } => Overlay::Review {
                content: preview.content(),
                origin: Some(summary),
                remember: None,
                deciding: cancel.is_some(),
                scroll: self.scroll,
            },
            RestoreState::Loading => Overlay::Detail {
                title: "Loading restore preview",
                body: "",
                scroll: 0,
                dockable: false,
                diff: false,
            },
            RestoreState::Stopped(message) => Overlay::Detail {
                title: "Restore stopped",
                body: message,
                scroll: self.scroll,
                dockable: false,
                diff: false,
            },
        }
    }

    fn stop(&mut self, message: String) {
        self.state = RestoreState::Stopped(safe_text(&message));
        self.scroll = 0;
    }
}

impl Controller {
    pub(super) fn fetch_edits(&mut self) {
        let session = self.session();
        if !session.opened {
            return;
        }
        let session_id = session.id;
        let store = session.engine.store.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        if picker.kind != Kind::Edits {
            return;
        }
        picker.request = request;
        picker.loading = true;
        let search = picker.query.text().trim().to_owned();
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let mut truncated = false;
            let choices = store
                .search_saved_edits(session_id, search, EDIT_LIMIT + 1)
                .await
                .map(|mut edits| {
                    truncated = edits.len() > EDIT_LIMIT as usize;
                    edits.truncate(EDIT_LIMIT as usize);
                    edits.into_iter().map(choice).collect()
                });
            let _ = tx.send(Update::Choices(request, choices, truncated));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn open_saved_edit(&mut self, entry: SavedEdit) {
        if entry.state == EditState::Restored {
            self.show_restored_edit(entry);
            return;
        }
        self.open_restore(RestoreTarget::Edit { edit: entry.id }, false);
    }

    pub(super) fn open_restore(&mut self, target: RestoreTarget, stage_prompt: bool) {
        self.open_revision(RestoreOperation::Edit {
            target,
            stage_prompt,
        });
    }

    pub(super) fn open_revision(&mut self, target: RestoreOperation) {
        let session = self.session();
        let id = session.id;
        let engine = session.engine.clone();
        let options = session.options.clone();
        let request = self.next_request();
        self.set_modal(Some(Modal::Restore(Box::new(RestorePage {
            request,
            scroll: 0,
            state: RestoreState::Loading,
        }))));
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = target
                .prepare(&engine, &options, id, CancellationToken::new())
                .await
                .map(|restore| Box::new(restore.into_preview()));
            let _ = tx.send(Update::RestoreLoaded(request, result));
        });
    }

    fn show_restored_edit(&mut self, entry: SavedEdit) {
        let paths = entry
            .file_paths
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            "{}\nWorkspace {}\nSaved {}\nRestored {}\n\n{paths}",
            entry.id,
            entry.workspace.display(),
            entry.created_at,
            entry.restored_at.as_deref().unwrap_or_default()
        );
        self.set_page(Some(Page::Detail {
            title: "Restored edit".into(),
            body: safe_text(&body),
            scroll: 0,
            diff: false,
        }));
    }

    pub(super) fn restore_loaded(&mut self, request: u64, result: Result<Box<OperationPreview>>) {
        let Some(Modal::Restore(page)) = &mut self.modal else {
            return;
        };
        if page.request != request {
            return;
        }
        match result {
            Ok(preview) => {
                let summary = preview.summary();
                page.state = RestoreState::Review {
                    preview,
                    summary,
                    cancel: None,
                };
                self.painted_review = None;
            }
            Err(error) => page.stop(format!("Could not preview restore · {error:#}")),
        }
    }

    pub(super) fn confirm_restore(&mut self) {
        let session = self.session();
        let id = session.id;
        let engine = session.engine.clone();
        let options = session.options.clone();
        let Some(Modal::Restore(page)) = &mut self.modal else {
            return;
        };
        let request = page.request;
        if page.applying() || self.painted_review != Some(PaintedReview::Restore(request)) {
            return;
        }
        let RestoreState::Review {
            preview,
            cancel: active,
            ..
        } = &mut page.state
        else {
            return;
        };
        let (target, confirmation) = preview.approval();
        let cancel = CancellationToken::new();
        *active = Some(cancel.clone());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = async {
                let restore = target
                    .prepare(&engine, &options, id, cancel.clone())
                    .await?;
                restore.apply(&confirmation, cancel).await
            }
            .await;
            let _ = tx.send(Update::RestoreFinished(id, request, result));
        });
    }

    pub(super) fn cancel_restore(&self) -> bool {
        if let Some(Modal::Restore(page)) = &self.modal
            && let RestoreState::Review {
                cancel: Some(cancel),
                ..
            } = &page.state
        {
            cancel.cancel();
            return true;
        }
        false
    }

    pub(super) fn restore_finished(
        &mut self,
        id: Uuid,
        request: u64,
        result: Result<RestoreCompletion>,
    ) {
        if let Some(session) = self.sessions.get_mut(&id) {
            session.session_state_stale = true;
        }
        let Some(Modal::Restore(page)) = &mut self.modal else {
            return;
        };
        if id != self.current || page.request != request {
            return;
        }
        match result {
            Ok(RestoreCompletion::Files(notice)) => {
                self.dismiss_modal();
                self.edit_notice(notice);
            }
            Ok(RestoreCompletion::Conversation {
                mut notice,
                draft,
                history,
            }) => {
                self.dismiss_modal();
                self.dismiss();
                self.activity_generation += 1;
                match history {
                    Ok(history) => self.session_mut().refresh_conversation(*history),
                    Err(error) => notice.push_str(&format!(" · Refresh failed · {error:#}")),
                }
                if let Some(draft) = draft
                    && let Some(prompt) = draft.prompt
                {
                    let session = self.session_mut();
                    if session.editor.text().is_empty()
                        && session.source_paths.is_empty()
                        && session.pictures.is_empty()
                    {
                        session.editor.set(prompt);
                        if draft.has_sources {
                            notice.push_str(" · Reattach sources before sending");
                        } else {
                            notice.push_str(" · Prompt ready to edit");
                        }
                    } else {
                        notice.push_str(" · Current draft kept");
                    }
                }
                self.set_notice(notice);
            }
            Err(error) => page.stop(format!("{error:#}")),
        }
        self.fetch_edits();
        self.fetch_checkpoints();
        self.fetch_branch_picker();
        self.fetch_timeline();
        self.refresh_activity_now();
    }

    fn edit_notice(&mut self, notice: String) {
        let notice = safe_text(&notice);
        if let Some(Page::Pick(picker)) = &mut self.page
            && matches!(
                picker.kind,
                Kind::Edits | Kind::Rewinds { .. } | Kind::Checkpoints { .. }
            )
        {
            picker.notice = Some(notice);
        } else {
            self.set_notice(notice);
        }
    }
}

fn choice(edit: SavedEdit) -> Choice {
    let mut primary = edit
        .file_paths
        .first()
        .map_or_else(|| edit.id.to_string(), |file| file.display().to_string());
    if edit.paths > 1 {
        primary.push_str(&format!(" · {} paths", edit.paths));
    }
    Choice {
        primary,
        detail: format!("{} · {}", edit.state.label(), edit.created_at),
        select: Selection::Edit(edit),
    }
}
