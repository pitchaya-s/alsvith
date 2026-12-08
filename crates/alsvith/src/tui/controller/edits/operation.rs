use alsvith_local::{
    engine::{Engine, Options},
    store::{
        ConversationPreview, ConversationReceipt, ConversationTarget, ForkDraft, SessionHistory,
    },
    workspace::{
        EditRestore, RestorePreview, RestoreTarget,
        checkpoints::{CheckpointPreview, Checkpoints, PreparedCheckpoint},
        prepare_restore,
    },
};
use anyhow::{Result, ensure};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::tui::view::ReviewContent;

#[derive(Clone, Copy)]
pub(in crate::tui::controller) enum RestoreOperation {
    Edit {
        target: RestoreTarget,
        stage_prompt: bool,
    },
    Checkpoint {
        id: Uuid,
        prune: bool,
    },
    Conversation {
        target: ConversationTarget,
        stage_prompt: bool,
    },
}

pub(in crate::tui) enum OperationPreview {
    Edit {
        preview: RestorePreview,
        stage_prompt: bool,
    },
    Checkpoint(CheckpointPreview),
    Conversation {
        preview: ConversationPreview,
        stage_prompt: bool,
    },
}

pub(super) enum PreparedRestore<'a> {
    Edit {
        engine: &'a Engine,
        restore: EditRestore<'a>,
        stage_prompt: bool,
    },
    Checkpoint(PreparedCheckpoint<'a>),
    Conversation {
        engine: &'a Engine,
        preview: ConversationPreview,
        stage_prompt: bool,
    },
}

pub(in crate::tui) enum RestoreCompletion {
    Files(String),
    Conversation {
        notice: String,
        draft: Option<ForkDraft>,
        history: Result<Box<SessionHistory>>,
    },
}

impl RestoreOperation {
    pub(super) async fn prepare<'a>(
        self,
        engine: &'a Engine,
        options: &Options,
        session: Uuid,
        cancel: CancellationToken,
    ) -> Result<PreparedRestore<'a>> {
        Ok(match self {
            Self::Edit {
                target,
                stage_prompt,
            } => PreparedRestore::Edit {
                engine,
                restore: prepare_restore(&engine.store, &engine.config, options, session, target)
                    .await?,
                stage_prompt,
            },
            Self::Checkpoint { id, prune } => PreparedRestore::Checkpoint(
                Checkpoints::open(&engine.store, &engine.config, options)?
                    .prepare(id, prune, cancel)
                    .await?,
            ),
            Self::Conversation {
                target,
                stage_prompt,
            } => PreparedRestore::Conversation {
                engine,
                preview: engine.store.preview_conversation(session, target).await?,
                stage_prompt,
            },
        })
    }
}

impl OperationPreview {
    pub(super) fn content(&self) -> ReviewContent<'_> {
        match self {
            Self::Edit { preview, .. } => ReviewContent::Restore(preview),
            Self::Checkpoint(preview) => ReviewContent::Checkpoint(preview),
            Self::Conversation { preview, .. } => ReviewContent::Conversation(preview),
        }
    }

    pub(super) fn approval(&self) -> (RestoreOperation, String) {
        match self {
            Self::Edit {
                preview,
                stage_prompt,
            } => (
                RestoreOperation::Edit {
                    target: preview.target,
                    stage_prompt: *stage_prompt,
                },
                preview.confirmation.clone(),
            ),
            Self::Checkpoint(preview) => (
                RestoreOperation::Checkpoint {
                    id: preview.checkpoint.id,
                    prune: preview.prune,
                },
                preview.confirmation.clone(),
            ),
            Self::Conversation {
                preview,
                stage_prompt,
            } => (
                RestoreOperation::Conversation {
                    target: preview.target,
                    stage_prompt: *stage_prompt,
                },
                preview.confirmation.clone(),
            ),
        }
    }

    pub(super) fn summary(&self) -> String {
        match self {
            Self::Edit { preview, .. } => {
                let redo = matches!(preview.target, RestoreTarget::Redo { .. });
                let action = if redo { "reapply" } else { "restore" };
                let mut summary = format!("{} to {action}", paths(preview.changes));
                if !preview.edits.is_empty() {
                    summary.push_str(&format!(" · {} saved edits", preview.edits.len()));
                }
                if let Some(history) = &preview.conversation {
                    summary.push_str(&format!(
                        " · {} turns set aside · {} brought back",
                        history.leaving, history.returning
                    ));
                }
                if !preview.unchanged.is_empty() {
                    let state = if redo {
                        "already reapplied"
                    } else {
                        "already original"
                    };
                    summary.push_str(&format!(" · {} {state}", preview.unchanged.len()));
                }
                if preview.pending.is_some() {
                    summary.push_str(" · Resuming");
                }
                summary
            }
            Self::Checkpoint(preview) => {
                let mut summary = format!("{} to restore", paths(preview.changes.len()));
                if preview.prune {
                    summary.push_str(" · Includes additional files");
                }
                if preview.checkpoint.git_head != preview.current_git_head {
                    summary.push_str(" · Git HEAD changed");
                }
                if preview.pending.is_some() {
                    summary.push_str(" · Resuming");
                }
                summary
            }
            Self::Conversation { preview, .. } => format!(
                "{} turns set aside · {} brought back",
                preview.leaving, preview.returning
            ),
        }
    }
}

impl PreparedRestore<'_> {
    pub(super) fn into_preview(self) -> OperationPreview {
        match self {
            Self::Edit {
                restore,
                stage_prompt,
                ..
            } => OperationPreview::Edit {
                preview: restore.into_preview(),
                stage_prompt,
            },
            Self::Checkpoint(restore) => OperationPreview::Checkpoint(restore.into_preview()),
            Self::Conversation {
                preview,
                stage_prompt,
                ..
            } => OperationPreview::Conversation {
                preview,
                stage_prompt,
            },
        }
    }

    pub(super) async fn apply(
        self,
        confirmation: &str,
        cancel: CancellationToken,
    ) -> Result<RestoreCompletion> {
        match self {
            Self::Edit {
                engine,
                restore,
                stage_prompt,
            } => {
                let receipt = restore.apply(confirmation, cancel).await?;
                if let Some(history) = receipt.conversation {
                    let heading = if receipt.redone {
                        "Redo complete"
                    } else {
                        "Rewind complete"
                    };
                    return Ok(complete_conversation(
                        engine,
                        history,
                        format!("{heading} · {} updated", paths(receipt.changes)),
                        stage_prompt,
                    )
                    .await);
                }
                let heading = match (receipt.redone, receipt.before) {
                    (true, _) => "Workspace rewind redone".into(),
                    (false, Some(before)) => format!("Workspace rewound before turn {before}"),
                    (false, None) => "Saved edit restored".into(),
                };
                Ok(RestoreCompletion::Files(format!(
                    "{heading} · {} updated",
                    paths(receipt.changes)
                )))
            }
            Self::Checkpoint(restore) => {
                let receipt = restore.apply(confirmation, cancel).await?;
                Ok(RestoreCompletion::Files(format!(
                    "Checkpoint restored · {} updated",
                    paths(receipt.changes)
                )))
            }
            Self::Conversation {
                engine,
                preview,
                stage_prompt,
            } => {
                ensure!(!cancel.is_cancelled(), "conversation revision cancelled");
                let receipt = engine
                    .store
                    .revise_conversation(preview.session, preview.target, confirmation.into())
                    .await?;
                let notice = match preview.target {
                    ConversationTarget::Before { .. } => "Conversation rewound",
                    ConversationTarget::Saved { .. } => "Conversation view restored",
                };
                Ok(complete_conversation(engine, receipt, notice.into(), stage_prompt).await)
            }
        }
    }
}

async fn complete_conversation(
    engine: &Engine,
    receipt: ConversationReceipt,
    notice: String,
    stage_prompt: bool,
) -> RestoreCompletion {
    let history = engine.browse_session(receipt.session).await.map(Box::new);
    let stage_prompt = stage_prompt
        && history
            .as_ref()
            .is_ok_and(|current| current.state.conversation_view == Some(receipt.view));
    RestoreCompletion::Conversation {
        notice,
        draft: stage_prompt.then_some(receipt.draft).flatten(),
        history,
    }
}

fn paths(count: usize) -> String {
    let label = if count == 1 { "path" } else { "paths" };
    format!("{count} {label}")
}
