use alsvith_core::{ActionResult, Event, EventBody};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::ConfigScope,
    store::{SessionOwner, journal::record_event},
    workspace::{EditBatch, Workspace},
};

impl SessionOwner<'_> {
    pub(crate) async fn publish_restore(
        &self,
        edit: Uuid,
        workspace: Workspace,
        batch: EditBatch,
        scope: ConfigScope,
        cancel: CancellationToken,
    ) -> Result<usize> {
        let change_count = batch.change_count();
        ensure!(!cancel.is_cancelled(), "restore cancelled");
        let prior = self.begin_restore(edit, batch.recovery_hint()).await?;
        let result = self
            .publish_restore_files(
                workspace,
                batch,
                scope,
                cancel,
                format!("Saved edit {edit}"),
            )
            .await?;
        match result {
            ActionResult::Completed { .. } => {
                self.finish_restore(edit).await?;
                Ok(change_count)
            }
            ActionResult::Rejected(error) => {
                self.discard_restore_intent(edit, prior).await?;
                bail!("{error}");
            }
            ActionResult::Uncertain(error) => bail!("restore interrupted for {edit}: {error}"),
        }
    }

    pub(super) async fn publish_restore_files(
        &self,
        workspace: Workspace,
        batch: EditBatch,
        scope: ConfigScope,
        cancel: CancellationToken,
        source: String,
    ) -> Result<ActionResult> {
        let lease = self.lease.clone();
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            if let Err(error) = scope.validate().and_then(|()| workspace.validate_scope()) {
                return ActionResult::Rejected(format!("{error:#}"));
            }
            batch.execute(&workspace, source, &cancel)
        })
        .await
        .context("restore worker stopped. The effect still needs reconciliation")
    }

    async fn begin_restore(&self, edit: Uuid, hint: String) -> Result<Option<String>> {
        let session = self.id;
        let lease = self.lease.clone();
        self.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = session.to_string();
            let id = edit.to_string();
            let source_batch: String = tx.query_row(
                "SELECT batch FROM workspace_edits WHERE session_id=?1 AND id=?2 AND restored_at IS NULL",
                params![key, id], |row| row.get(0),
            ).optional()?.context("the saved edit was restored or is no longer retained")?;
            let prior: Option<String> = tx.query_row(
                "SELECT description FROM pending_effects WHERE session_id=?1 AND id=?2",
                params![key, id], |row| row.get(0),
            ).optional()?;
            let description = format!(
                "Restore of saved edit {edit}\n{hint}\nOriginal recovery files start with .alsvith-recovery-{source_batch}-.\nPreview a restore with alsvth sessions restore {session} {edit}."
            );
            tx.execute(
                "INSERT INTO pending_effects (session_id, id, description) VALUES (?1, ?2, ?3)
                 ON CONFLICT (session_id, id) DO UPDATE SET description=excluded.description",
                params![key, id, description],
            )?;
            tx.commit()?;
            Ok(prior)
        }).await
    }

    async fn discard_restore_intent(&self, edit: Uuid, prior: Option<String>) -> Result<()> {
        let session = self.id;
        let lease = self.lease.clone();
        self.store
            .write(move |db| {
                let _lease = lease;
                let key = session.to_string();
                let id = edit.to_string();
                if let Some(description) = prior {
                    db.execute(
                        "UPDATE pending_effects SET description=?3 WHERE session_id=?1 AND id=?2",
                        params![key, id, description],
                    )?;
                } else {
                    db.execute(
                        "DELETE FROM pending_effects WHERE session_id=?1 AND id=?2",
                        params![key, id],
                    )?;
                }
                Ok(())
            })
            .await
    }

    async fn finish_restore(&self, edit: Uuid) -> Result<()> {
        let session = self.id;
        let lease = self.lease.clone();
        self.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(tx.execute(
                "UPDATE workspace_edits SET restored_at=CURRENT_TIMESTAMP WHERE session_id=?1 AND id=?2 AND restored_at IS NULL",
                params![session.to_string(), edit.to_string()],
            )? == 1, "saved edit is no longer available");
            record_event(&tx, Event {
                session_id: session,
                run_id: Uuid::new_v4(),
                sequence: None,
                body: EventBody::EffectAcknowledged { id: edit, restored: true },
            })?;
            tx.commit()?;
            Ok(())
        }).await.context("could not commit the restore receipt. Inspect the pending effect")
    }
}
