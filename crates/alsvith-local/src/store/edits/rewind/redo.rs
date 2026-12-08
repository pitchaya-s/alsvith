use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

use crate::{
    store::{ConversationPreview, ConversationTarget, SessionOwner, session_exists},
    workspace::{EditBatch, Workspace},
};

use super::{PendingRewind, Rewind, ensure_pending_target, preview_conversation_leg, read_pending};
use crate::store::edits::SavedFile;

pub(crate) struct RedoSnapshot {
    pub id: Uuid,
    pub before: i64,
    pub edit_ids: Vec<Uuid>,
    pub workspace: PathBuf,
    pub root_identity: String,
    pub files: Vec<SavedFile>,
    pub pending: Option<PendingRewind>,
    pub conversation: Option<ConversationPreview>,
}

impl SessionOwner<'_> {
    pub(crate) async fn redo_snapshot(&self, selected: Option<Uuid>) -> Result<RedoSnapshot> {
        let session = self.id;
        self.store
            .read(move |db| {
                ensure!(
                    session_exists(db, session)?,
                    "session {session} does not exist"
                );
                let pending = read_pending(db, session)?;
                if let Some(pending) = &pending {
                    ensure_pending_target(pending, session, pending.redo)?;
                }
                let snapshot = load(db, session, selected, pending)?;
                ensure_available(db, session, snapshot.id)?;
                Ok(snapshot)
            })
            .await
    }
}

fn load(
    db: &Connection,
    session: Uuid,
    selected: Option<Uuid>,
    pending: Option<PendingRewind>,
) -> Result<RedoSnapshot> {
    let mut query = db.prepare(
        "SELECT r.id, r.before_sequence, r.edit_ids, r.workspace, r.root_identity, r.files,
                json_extract(e.body, '$.conversation_view')
         FROM workspace_redos r JOIN events e ON e.session_id = r.session_id AND e.seq = r.rewind_sequence
         WHERE r.session_id = ?1
         ORDER BY r.rewind_sequence DESC LIMIT 1",
    )?;
    let mut rows = query.query([session.to_string()])?;
    let row = rows
        .next()?
        .context("no retained workspace rewind to redo")?;
    let id = Uuid::parse_str(row.get_ref(0)?.as_str()?)?;
    let before = row.get(1)?;
    let edit_ids: Vec<Uuid> = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
    ensure!(
        selected.is_none_or(|selected| selected == id),
        "the latest workspace rewind changed. Preview the current diff"
    );
    if let Some(pending) = &pending {
        ensure!(
            pending.id == id && pending.before == before && pending.edit_ids == edit_ids,
            "saved inputs for pending redo {id} changed"
        );
    }
    let view = row
        .get::<_, Option<String>>(6)?
        .map(|view| Uuid::parse_str(&view))
        .transpose()?;
    let conversation = preview_conversation_leg(
        db,
        session,
        pending.as_ref(),
        view.map(|view| ConversationTarget::Saved { view }),
    )?;
    Ok(RedoSnapshot {
        id,
        before,
        edit_ids,
        workspace: PathBuf::from(row.get_ref(3)?.as_str()?),
        root_identity: row.get(4)?,
        files: serde_json::from_str(row.get_ref(5)?.as_str()?)?,
        pending,
        conversation,
    })
}

pub(super) fn ensure_available(db: &Connection, session: Uuid, id: Uuid) -> Result<()> {
    let key = session.to_string();
    let id = id.to_string();
    let latest: Option<String> = db
        .query_row(
            "SELECT id FROM workspace_redos WHERE session_id = ?1 AND rewind_sequence IS NOT NULL
             ORDER BY rewind_sequence DESC LIMIT 1",
            [&key],
            |row| row.get(0),
        )
        .optional()?;
    ensure!(
        latest.as_ref() == Some(&id),
        "the workspace rewind expired or changed. Preview the current diff"
    );
    let blocking: Option<String> = db
        .query_row(
            "SELECT id FROM pending_effects WHERE session_id = ?1 AND id <> ?2 LIMIT 1",
            params![key, id],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(blocking) = blocking {
        anyhow::bail!(
            "effect {blocking} needs reconciliation. Inspect it with alsvth sessions pending {session}"
        );
    }
    Ok(())
}

pub(super) fn capture(
    tx: &Transaction<'_>,
    session: &str,
    id: &str,
    rewind: &Rewind,
    workspace: &Workspace,
    batch: &EditBatch,
) -> Result<()> {
    let limits = rewind.limits;
    if !limits.enabled || limits.max_entries == 0 {
        return Ok(());
    }
    let changing = || batch.changes.iter().filter(|change| change.is_change());
    let bytes: usize = changing()
        .filter_map(|change| change.baseline.as_ref())
        .map(|source| source.bytes.len())
        .sum();
    if bytes > limits.max_bytes as usize {
        return Ok(());
    }
    let files = changing()
        .map(SavedFile::capture)
        .collect::<Result<Vec<_>>>()?;
    let workspace_path = workspace
        .root()
        .to_str()
        .context("workspace path is not UTF-8")?;
    tx.execute(
        "INSERT INTO workspace_redos (id, session_id, workspace, root_identity, before_sequence, edit_ids, files, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            id, session, workspace_path, workspace.identity()?, rewind.before,
            serde_json::to_string(&rewind.edit_ids)?, serde_json::to_string(&files)?, u32::try_from(bytes)?
        ],
    )?;
    Ok(())
}

pub(super) fn settle(
    tx: &Transaction<'_>,
    session: &str,
    id: &str,
    rewind: &Rewind,
    sequence: i64,
) -> Result<()> {
    if rewind.redo.is_some() {
        ensure!(
            tx.execute(
                "DELETE FROM workspace_redos WHERE session_id = ?1 AND id = ?2",
                params![session, id]
            )? == 1,
            "the saved redo is no longer available"
        );
        return Ok(());
    }
    let changed = tx.execute(
        "UPDATE workspace_redos SET rewind_sequence = ?3
         WHERE session_id = ?1 AND id = ?2 AND rewind_sequence IS NULL",
        params![session, id, sequence],
    )?;
    if changed == 0 {
        // An undo with no inverse ends the redo stack at this point.
        tx.execute(
            "DELETE FROM workspace_redos WHERE session_id = ?1",
            [session],
        )?;
    } else {
        prune_redos(tx, rewind.limits.max_entries, rewind.limits.max_bytes)?;
    }
    Ok(())
}

pub(in crate::store) fn prune_redos(tx: &Transaction<'_>, entries: u32, bytes: u32) -> Result<()> {
    tx.execute(
        "WITH ranked AS (
            SELECT r.id,
                   row_number() OVER (ORDER BY r.rowid DESC) AS position,
                   sum(r.bytes) OVER (ORDER BY r.rowid DESC) AS accumulated
            FROM workspace_redos AS r WHERE r.rewind_sequence IS NOT NULL
              AND NOT EXISTS (SELECT 1 FROM pending_effects AS p WHERE p.session_id = r.session_id AND p.id = r.id)
        )
        DELETE FROM workspace_redos WHERE id IN (
            SELECT id FROM ranked WHERE position > ?1 OR accumulated > ?2
        )",
        params![entries, bytes],
    )?;
    Ok(())
}

pub(in crate::store) fn invalidate_after_workspace_edit(
    tx: &Transaction<'_>,
    session: &str,
    edit: &str,
) -> Result<()> {
    tx.execute(
        "DELETE FROM workspace_redos WHERE session_id = ?1 AND EXISTS (
            SELECT 1 FROM events WHERE session_id = ?1
              AND json_extract(body, '$.event') = 'tool_started'
              AND json_extract(body, '$.plan.effect') = 'workspace_edit'
              AND json_extract(body, '$.id') = ?2
        )",
        params![session, edit],
    )?;
    Ok(())
}

pub(in crate::store) fn invalidate_abandoned_rewind(
    tx: &Transaction<'_>,
    session: &str,
    edit: &str,
    restored: bool,
) -> Result<()> {
    let group: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM workspace_rewinds WHERE session_id = ?1 AND id = ?2)",
        params![session, edit],
        |row| row.get(0),
    )?;
    if group || restored {
        tx.execute(
            "DELETE FROM workspace_redos WHERE session_id = ?1",
            [session],
        )?;
    } else {
        invalidate_after_workspace_edit(tx, session, edit)?;
    }
    Ok(())
}
