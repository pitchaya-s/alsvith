use alsvith_local::workspace::checkpoints::{CheckpointInfo, Checkpoints};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    safe_text,
    tui::picker::{Choice, Kind, Selection},
};

use super::{Controller, Page, Update, edits::RestoreOperation};

const CHECKPOINT_LIMIT: u32 = 200;

impl Controller {
    pub(super) fn fetch_checkpoints(&mut self) {
        if !matches!(&self.page, Some(Page::Pick(picker)) if matches!(picker.kind, Kind::Checkpoints { .. }))
        {
            return;
        }
        let session = self.session();
        let engine = session.engine.clone();
        let options = session.options.clone();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let tx = self.tx.settled.clone();
        let job = tokio::spawn(async move {
            let result = async {
                let access = Checkpoints::open(&engine.store, &engine.config, &options)?;
                let pending = access.pending().await?;
                let mut entries = access.list(CHECKPOINT_LIMIT + 1).await?;
                let limited = entries.len() > CHECKPOINT_LIMIT as usize;
                entries.truncate(CHECKPOINT_LIMIT as usize);
                let choices = entries
                    .into_iter()
                    .map(|checkpoint| {
                        let state = if pending
                            .as_ref()
                            .is_some_and(|pending| pending.target == checkpoint.id)
                        {
                            "Pending restore"
                        } else if checkpoint.full_workspace {
                            "Workspace"
                        } else {
                            "Pre-restore"
                        };
                        Choice {
                            primary: checkpoint.name,
                            detail: format!(
                                "{state} · {} paths · {} · {}",
                                checkpoint.paths,
                                checkpoint.created_at,
                                &checkpoint.id.simple().to_string()[..8]
                            ),
                            select: Selection::Checkpoint(checkpoint.id),
                        }
                    })
                    .collect();
                Ok::<_, anyhow::Error>((choices, limited))
            }
            .await;
            let (choices, limited) = match result {
                Ok((choices, limited)) => (Ok(choices), limited),
                Err(error) => (Err(error), false),
            };
            let _ = tx.send(Update::Choices(request, choices, limited));
        });
        picker.track_search(job.abort_handle());
    }

    pub(super) fn select_checkpoint(&mut self, id: Uuid) {
        let prune = matches!(&self.page, Some(Page::Pick(picker)) if picker.kind == (Kind::Checkpoints { prune: true }));
        self.open_revision(RestoreOperation::Checkpoint { id, prune });
    }

    pub(super) fn save_workspace_checkpoint(&mut self, name: &str) {
        if name.is_empty() {
            self.set_notice("Enter a name with /checkpoint".into());
            return;
        }
        if !self.settings_ready() {
            return;
        }
        let session = self.session();
        let id = session.id;
        let engine = session.engine.clone();
        let options = session.options.clone();
        let name = name.to_owned();
        self.set_notice("Saving workspace checkpoint".into());
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = async {
                Checkpoints::open(&engine.store, &engine.config, &options)?
                    .save(name, CancellationToken::new())
                    .await
            }
            .await;
            let _ = tx.send(Update::CheckpointSaved(id, result));
        });
    }

    pub(super) fn checkpoint_saved(&mut self, id: Uuid, result: Result<CheckpointInfo>) {
        if id != self.current {
            return;
        }
        let message = match result {
            Ok(checkpoint) => format!(
                "Checkpoint saved · {} · {} paths",
                checkpoint.name, checkpoint.paths
            ),
            Err(error) => format!("Could not save checkpoint · {error:#}"),
        };
        self.set_notice(safe_text(&message));
        self.fetch_checkpoints();
    }
}
