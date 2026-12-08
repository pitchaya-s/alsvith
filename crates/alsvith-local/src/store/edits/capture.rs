use std::sync::Arc;

use alsvith_core::Status;
use anyhow::{Context, Result, ensure};
use rusqlite::{Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::{
    config::EditHistory,
    store::{SessionLease, SessionOwner, Store},
    workspace::{EditBatch, Workspace},
};

use super::{SavedFile, retention, rewind};

#[derive(Clone)]
pub(crate) struct EditRecorder {
    store: Store,
    session: Uuid,
    // Keep the session owned while a blocking write can still touch the workspace.
    lease: Arc<SessionLease>,
    limits: EditHistory,
}

impl SessionOwner<'_> {
    pub(crate) fn edit_recorder(&self, limits: EditHistory) -> Option<EditRecorder> {
        limits.enabled.then(|| EditRecorder {
            store: self.store.clone(),
            session: self.id,
            lease: self.lease.clone(),
            limits,
        })
    }
}

impl EditRecorder {
    pub(crate) async fn capture(
        &self,
        edit: Uuid,
        workspace: &Workspace,
        batch: &EditBatch,
    ) -> Result<()> {
        let workspace_path = workspace.root().to_owned();
        let root_identity = workspace.identity()?;
        let batch_id = batch.id;
        let files = batch
            .changes
            .iter()
            .map(SavedFile::capture)
            .collect::<Result<Vec<_>>>()?;
        let bytes: usize = files
            .iter()
            .filter_map(|file| file.original.as_ref())
            .map(|file| file.text.len())
            .sum();
        let bytes = u32::try_from(bytes)?;
        let file_count = u32::try_from(files.len())?;
        let lease = self.lease.clone();
        let session = self.session;
        let limits = self.limits;
        self.store.write(move |db| {
            let _lease = lease;
            let workspace = workspace_path.to_str().context("workspace path is not UTF-8")?;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let id = edit.to_string();
            let session_key = session.to_string();
            ensure!(tx.execute(
                "INSERT INTO workspace_edits (id, session_id, workspace, root_identity, batch, file_count, bytes, max_entries, max_bytes)
                 SELECT p.id, p.session_id, s.workspace, ?4, ?5, ?6, ?7, ?8, ?9
                 FROM pending_effects p JOIN sessions s ON s.id=p.session_id
                 WHERE p.id=?1 AND p.session_id=?2 AND s.workspace=?3",
                params![id, session_key, workspace, root_identity, batch_id.to_string(), file_count, bytes, limits.max_entries, limits.max_bytes],
            )? == 1, "the edit has no committed intent in this workspace");
            {
                let mut insert = tx.prepare(
                    "INSERT INTO workspace_edit_files (edit_id, position, path, original, original_mode, replacement_digest, replacement_mode)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )?;
                for (position, file) in files.into_iter().enumerate() {
                    let path = file.path.to_str().context("edit path is not UTF-8")?;
                    let (original, original_mode) = match file.original {
                        Some(original) => (Some(original.text), Some(original.mode)),
                        None => (None, None),
                    };
                    let (digest, replacement_mode) = match file.replacement {
                        Some(replacement) => (Some(replacement.digest), Some(replacement.mode)),
                        None => (None, None),
                    };
                    insert.execute(params![id, u32::try_from(position)?, path, original, original_mode, digest, replacement_mode])?;
                }
            }
            tx.execute(
                "UPDATE pending_effects SET description=description || ?3 WHERE session_id=?1 AND id=?2",
                params![session_key, id, format!("\nPreview a restore with alsvth sessions restore {session} {edit}.")],
            )?;
            tx.commit()?;
            Ok(())
        }).await
    }
}

pub(crate) fn settle_edit(
    tx: &Transaction<'_>,
    session: &str,
    edit: &str,
    status: Status,
) -> Result<()> {
    match status {
        Status::Completed => {
            tx.execute(
                "UPDATE workspace_edits SET applied=1 WHERE session_id=?1 AND id=?2",
                params![session, edit],
            )?;
            prune_for_edit(tx, session, edit)?;
        }
        Status::Uncertain => {}
        _ => {
            tx.execute(
                "DELETE FROM workspace_edits WHERE session_id=?1 AND id=?2 AND acknowledged=0",
                params![session, edit],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn acknowledge_edit(tx: &Transaction<'_>, session: &str, edit: &str) -> Result<()> {
    tx.execute(
        "UPDATE workspace_edits SET acknowledged=1 WHERE session_id=?1 AND id=?2",
        params![session, edit],
    )?;
    prune_for_edit(tx, session, edit)
}

fn prune_for_edit(tx: &Transaction<'_>, session: &str, edit: &str) -> Result<()> {
    let Some((entries, bytes)) = retention(tx, session, edit)? else {
        return Ok(());
    };
    tx.execute(
        "WITH settled AS (
            SELECT e.id, e.rowid AS sequence, e.bytes
            FROM workspace_edits AS e
            WHERE NOT EXISTS (SELECT 1 FROM pending_effects AS p WHERE p.id=e.id AND p.session_id=e.session_id)
              AND NOT EXISTS (
                  SELECT 1 FROM workspace_rewinds AS w, json_each(w.edit_ids) AS ids
                  WHERE w.session_id=e.session_id AND ids.value=e.id
              )
        ), ranked AS (
            SELECT id,
                   row_number() OVER (ORDER BY sequence DESC) AS position,
                   sum(bytes) OVER (ORDER BY sequence DESC) AS accumulated
            FROM settled WHERE bytes<=?2
        )
        DELETE FROM workspace_edits WHERE id IN (
            SELECT id FROM ranked WHERE position>?1 OR accumulated>?2
            UNION ALL SELECT id FROM settled WHERE bytes>?2
        )",
        params![entries, bytes],
    )?;
    rewind::prune_redos(tx, entries, bytes)?;
    Ok(())
}
