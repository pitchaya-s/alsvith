use alsvith_core::{ActionResult, Event, EventBody};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{TransactionBehavior, params};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::ConfigScope,
    store::{ConversationReceipt, SessionOwner, journal::record_event, transcript::Revision},
    workspace::{EditBatch, Workspace},
};

use super::{PendingRewind, Rewind, read_pending, redo};

impl SessionOwner<'_> {
    pub(crate) async fn publish_revision(
        &self,
        rewind: Rewind,
        workspace: Workspace,
        batch: EditBatch,
        scope: ConfigScope,
        cancel: CancellationToken,
    ) -> Result<(Uuid, usize, Option<ConversationReceipt>)> {
        let operation = if rewind.redo.is_some() {
            "redo"
        } else {
            "rewind"
        };
        ensure!(!cancel.is_cancelled(), "{operation} cancelled");
        let changes = batch.change_count();
        let id = rewind
            .pending
            .as_ref()
            .map(|pending| pending.id)
            .or(rewind.redo)
            .unwrap_or_else(Uuid::new_v4);
        let (workspace, batch, prior) = self.begin_revision(id, &rewind, workspace, batch).await?;
        let result = self
            .publish_restore_files(
                workspace,
                batch,
                scope,
                cancel,
                format!("Workspace {operation} {id}"),
            )
            .await?;
        match result {
            ActionResult::Completed { .. } => {
                let conversation = self.finish_revision(id, rewind, changes).await?;
                Ok((id, changes, conversation))
            }
            ActionResult::Rejected(error) => {
                self.discard_revision_attempt(id, rewind.pending, prior)
                    .await?;
                bail!("{error}");
            }
            ActionResult::Uncertain(error) => {
                bail!("{operation} {id} interrupted: {error}. Open a fresh preview to resume")
            }
        }
    }

    async fn begin_revision(
        &self,
        id: Uuid,
        rewind: &Rewind,
        workspace: Workspace,
        batch: EditBatch,
    ) -> Result<(Workspace, EditBatch, Option<String>)> {
        let session = self.id;
        let lease = self.lease.clone();
        let before = rewind.before;
        let count = rewind.edit_ids.len();
        let ids = serde_json::to_string(&rewind.edit_ids)?;
        let saved = rewind.clone();
        let mut attempts = saved
            .pending
            .as_ref()
            .map_or_else(Vec::new, |pending| pending.batches.clone());
        attempts.push(batch.id);
        let attempts = serde_json::to_string(&attempts)?;
        let instruction = if saved.redo.is_some() {
            format!(
                "Workspace redo of rewind {id}\n{}\nPreview the remaining changes with alsvth sessions redo {session}.",
                batch.recovery_hint()
            )
        } else {
            let scope = if saved.conversation.is_some() {
                " --conversation"
            } else {
                ""
            };
            format!(
                "Workspace rewind before turn {before}\n{}\nPreview the remaining changes with alsvth sessions rewind {session} --before {before}{scope}.",
                batch.recovery_hint()
            )
        };
        self.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(
                read_pending(&tx, session)? == saved.pending,
                "the pending rewind changed. Preview the current diff"
            );
            let key = session.to_string();
            if let Some(approved) = &saved.conversation {
                Revision::inspect(&tx, session, approved.target, saved.pending.as_ref().map(|pending| pending.id))?
                    .require_selection(approved)?;
            }
            if saved.redo.is_some() {
                redo::ensure_available(&tx, session, id)?;
            } else {
                let retained: bool = tx.query_row(
                    "SELECT count(*) = ?3 FROM workspace_edits AS e
                 WHERE e.session_id = ?1 AND e.applied = 1 AND e.restored_at IS NULL
                   AND e.id IN (SELECT value FROM json_each(?2))
                   AND NOT EXISTS (
                       SELECT 1 FROM pending_effects AS p WHERE p.session_id=e.session_id AND p.id=e.id
                   )",
                    params![key, ids, i64::try_from(count)?],
                    |row| row.get(0),
                )?;
                ensure!(retained, "the rewind snapshots changed or expired. Preview the current diff");
            }
            let id = id.to_string();
            let prior = if saved.pending.is_some() {
                let prior = tx.query_row(
                    "SELECT description FROM pending_effects WHERE session_id = ?1 AND id = ?2",
                    params![key, id],
                    |row| row.get(0),
                )?;
                tx.execute(
                    "UPDATE pending_effects SET description = ?3 WHERE session_id = ?1 AND id = ?2",
                    params![key, id, instruction],
                )?;
                tx.execute(
                    "UPDATE workspace_rewinds SET batches = ?3 WHERE session_id = ?1 AND id = ?2",
                    params![key, id, attempts],
                )?;
                Some(prior)
            } else {
                tx.execute(
                    "INSERT INTO pending_effects(session_id, id, description) VALUES (?1, ?2, ?3)",
                    params![key, id, instruction],
                )?;
                tx.execute(
                    "INSERT INTO workspace_rewinds(session_id, id, before_sequence, edit_ids, batches)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![key, id, before, ids, attempts],
                )?;
                if let Some(approved) = &saved.conversation {
                    tx.execute(
                        "INSERT INTO workspace_rewind_conversations (session_id, selection) VALUES (?1, ?2)",
                        params![key, serde_json::to_string(approved)?],
                    )?;
                }
                if saved.redo.is_none() {
                    redo::capture(&tx, &key, &id, &saved, &workspace, &batch)?;
                }
                None
            };
            tx.commit()?;
            Ok((workspace, batch, prior))
        }).await
    }

    async fn discard_revision_attempt(
        &self,
        id: Uuid,
        pending: Option<PendingRewind>,
        prior: Option<String>,
    ) -> Result<()> {
        let key = self.id.to_string();
        let lease = self.lease.clone();
        self.store
            .write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let id = id.to_string();
                if let Some(pending) = pending {
                    let batches = serde_json::to_string(&pending.batches)?;
                    tx.execute(
                    "UPDATE pending_effects SET description = ?3 WHERE session_id = ?1 AND id = ?2",
                    params![key, id, prior.context("rewind has no previous description")?],
                )?;
                    tx.execute(
                    "UPDATE workspace_rewinds SET batches = ?3 WHERE session_id = ?1 AND id = ?2",
                    params![key, id, batches],
                )?;
                } else {
                    tx.execute(
                        "DELETE FROM pending_effects WHERE session_id = ?1 AND id = ?2",
                        params![key, id],
                    )?;
                    tx.execute(
                        "DELETE FROM workspace_redos WHERE session_id = ?1 AND id = ?2 AND rewind_sequence IS NULL",
                        params![key, id],
                    )?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
    }

    async fn finish_revision(
        &self,
        id: Uuid,
        rewind: Rewind,
        changes: usize,
    ) -> Result<Option<ConversationReceipt>> {
        let session = self.id;
        let lease = self.lease.clone();
        let operation = if rewind.redo.is_some() {
            "redo"
        } else {
            "rewind"
        };
        self.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = session.to_string();
            let pending = read_pending(&tx, session)?.context("the workspace revision is no longer pending")?;
            ensure!(
                pending.id == id && pending.conversation == rewind.conversation,
                "the pending workspace revision changed"
            );
            let conversation = pending.conversation.map(|approved| {
                let revision = Revision::inspect(&tx, session, approved.target, Some(id))?;
                revision.require_selection(&approved)?;
                revision.publish(&tx)
            }).transpose()?;
            let ids = serde_json::to_string(&rewind.edit_ids)?;
            let body = if rewind.redo.is_some() {
                tx.execute(
                    "UPDATE workspace_edits SET restored_at = NULL WHERE session_id = ?1
                     AND id IN (SELECT value FROM json_each(?2))",
                    params![key, ids],
                )?;
                EventBody::WorkspaceRedone {
                    id, before: rewind.before, edits: rewind.edit_ids.clone(),
                    changes, recovery_files: rewind.recovery_files.clone(),
                    conversation_view: conversation.as_ref().map(|receipt| receipt.preserved),
                }
            } else {
                ensure!(tx.execute(
                    "UPDATE workspace_edits SET restored_at = CURRENT_TIMESTAMP
                     WHERE session_id = ?1 AND restored_at IS NULL AND id IN (SELECT value FROM json_each(?2))",
                    params![key, ids],
                )? == rewind.edit_ids.len(), "a rewound edit is no longer available");
                EventBody::WorkspaceRewound {
                    id, before: rewind.before, edits: rewind.edit_ids.clone(),
                    changes, recovery_files: rewind.recovery_files.clone(),
                    conversation_view: conversation.as_ref().map(|receipt| receipt.preserved),
                }
            };
            let sequence = record_event(&tx, Event {
                session_id: session,
                run_id: id,
                sequence: None,
                body,
            })?;
            redo::settle(&tx, &key, &id.to_string(), &rewind, sequence)?;
            tx.commit()?;
            Ok(conversation)
        }).await.with_context(|| format!("could not commit the {operation} receipt. Open a fresh preview to reconcile it"))
    }
}
