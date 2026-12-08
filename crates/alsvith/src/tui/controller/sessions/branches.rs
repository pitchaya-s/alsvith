use uuid::Uuid;

use alsvith_local::store::{BranchNode, ForkDraft};

use super::reopen::SessionOpening;
use crate::tui::{
    controller::{Controller, Page, Update},
    picker::{Choice, Kind, Selection},
    state::{Session, first_line},
};

impl Controller {
    pub(in crate::tui::controller) fn fetch_branch_picker(&mut self) {
        if !matches!(&self.page, Some(Page::Pick(picker)) if matches!(picker.kind, Kind::Forks | Kind::Rewinds { .. } | Kind::Branches))
        {
            return;
        }
        let source = self.session();
        if !source.opened {
            return;
        }
        let (store, id) = (source.engine.store.clone(), source.id);
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let kind = picker.kind;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let result = if kind == Kind::Branches {
                store.session_tree(id).await.map(|nodes| {
                    nodes
                        .into_iter()
                        .map(|node| branch_choice(id, node))
                        .collect()
                })
            } else {
                let points = if let Kind::Rewinds { conversation, .. } = kind {
                    store.rewind_points(id, conversation).await
                } else {
                    store.fork_points(id).await
                };
                points.map(|points| {
                    points
                        .into_iter()
                        .map(|point| Choice {
                            primary: point.prompt,
                            detail: format!(
                                "Event {} · {}",
                                point.sequence,
                                point.outcome.replace('_', " ")
                            ),
                            select: if let Kind::Rewinds {
                                conversation,
                                stage_prompt,
                            } = kind
                            {
                                Selection::Rewind {
                                    before: point.sequence,
                                    conversation,
                                    stage_prompt,
                                }
                            } else {
                                Selection::Fork(point.sequence)
                            },
                        })
                        .collect()
                })
            };
            let _ = tx.send(Update::Choices(request, result, false));
        });
        picker.track_search(job.abort_handle());
    }

    pub(in crate::tui::controller) fn branch(&mut self, before: Option<i64>) {
        if !self.settings_ready() {
            return;
        }
        let view = self.session();
        if !view.opened || view.task.is_some() || view.queue.save.saving() {
            self.set_notice("Branching requires a settled conversation".into());
            return;
        }
        let source = view.id;
        let destination = Uuid::new_v4();
        let store = view.engine.store.clone();
        let opening = SessionOpening::from_branch(view, self.launch_options.clone());
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        self.set_notice("Creating session branch".into());
        tokio::spawn(async move {
            let result = async {
                let draft = if let Some(sequence) = before {
                    Some(store.fork_turn(source, destination, sequence).await?)
                } else {
                    store.branch(source, destination, None).await?;
                    None
                };
                let mut opened = opening.open(destination, None, true).await?;
                opened.draft = draft;
                Ok(Box::new(opened))
            }
            .await;
            let _ = tx.send(Update::History(request, destination, result));
        });
    }
}

fn branch_choice(current: Uuid, node: BranchNode) -> Choice {
    let label = node
        .title
        .as_deref()
        .or(node.prompt.as_deref())
        .map_or_else(|| "No new turns".into(), first_line);
    let primary = if node.depth == 0 {
        label
    } else {
        format!("{}↳ {label}", "  ".repeat(node.depth.min(6) - 1))
    };
    let relation = if node.id == current {
        "Current".into()
    } else if node.parent_session_id.is_none() {
        "Original".into()
    } else if node.depth == 0 {
        "Source unavailable".into()
    } else if let Some(sequence) = node.parent_sequence {
        format!("From event {sequence}")
    } else {
        "Before first turn".into()
    };
    let state = if node.archived { " · Archived" } else { "" };
    Choice {
        primary,
        detail: format!("{relation}{state} · {}", &node.id.to_string()[..8]),
        select: Selection::Session(node.id),
    }
}

impl Session {
    pub(in crate::tui::controller) fn stage_fork(&mut self, draft: ForkDraft) {
        self.notice = if let Some(prompt) = draft.prompt {
            self.editor.set(prompt);
            if draft.has_sources {
                "Prompt ready to edit · Reattach sources"
            } else {
                "Forked conversation · Edit or send the prompt"
            }
        } else {
            "Forked conversation · Enter a new prompt"
        }
        .into();
    }
}
