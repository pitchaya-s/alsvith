mod capture;
mod restore;
mod rewind;

use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    matching::fuzzy_score,
    workspace::{FileChange, Replacement, normal_path},
};

use super::{SessionOwner, Store};

pub(crate) use capture::EditRecorder;
pub(super) use capture::{acknowledge_edit, settle_edit};
pub(crate) use rewind::{PendingRewind, RedoSnapshot, Rewind, RewindSnapshot};
pub(super) use rewind::{
    ensure_conversation_available, invalidate_abandoned_rewind, invalidate_after_workspace_edit,
    pending_conversation,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EditState {
    Pending,
    Applied,
    Unconfirmed,
    Restored,
}

impl EditState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Applied => "applied",
            Self::Unconfirmed => "unconfirmed",
            Self::Restored => "restored",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct SavedEdit {
    pub id: Uuid,
    pub workspace: PathBuf,
    pub paths: u32,
    pub file_paths: Vec<PathBuf>,
    pub bytes: u32,
    pub state: EditState,
    pub created_at: String,
    pub restored_at: Option<String>,
}

impl SavedEdit {
    pub fn search_score(&self, query: &str) -> Option<usize> {
        self.file_paths
            .iter()
            .filter_map(|path| fuzzy_score(path.to_str()?, query))
            .min()
            .or_else(|| fuzzy_score(self.state.label(), query))
            .or_else(|| fuzzy_score(&self.id.to_string(), query))
    }
}

pub(crate) struct EditSnapshot {
    pub entry: SavedEdit,
    pub root_identity: String,
    pub batch: Uuid,
    pub files: Vec<SavedFile>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct SavedFile {
    pub path: PathBuf,
    pub original: Option<SavedText>,
    pub replacement: Option<FileStamp>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct SavedText {
    pub text: String,
    pub mode: u32,
}

impl From<SavedText> for Replacement {
    fn from(file: SavedText) -> Self {
        Self::text(file.text, file.mode)
    }
}

#[derive(Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct FileStamp {
    pub digest: String,
    pub mode: u32,
}

impl FileStamp {
    pub(crate) fn of(file: &Replacement) -> Self {
        Self::for_bytes(&file.bytes, file.mode)
    }

    pub(crate) fn for_bytes(bytes: &[u8], mode: u32) -> Self {
        Self {
            digest: format!("{:x}", Sha256::digest(bytes)),
            mode,
        }
    }
}

impl SavedFile {
    fn capture(change: &FileChange) -> Result<Self> {
        let original = change.baseline.as_ref().map(|file| -> Result<_> {
            Ok(SavedText {
                text: std::str::from_utf8(&file.bytes)?.to_owned(),
                mode: file.permissions(),
            })
        });
        Ok(Self {
            path: normal_path(&change.path).context("invalid path in prepared edit")?,
            original: original.transpose()?,
            replacement: change.replacement.as_ref().map(FileStamp::of),
        })
    }
}

const SUMMARY: &str = "e.id, e.workspace, e.file_count, e.bytes, e.created_at, e.restored_at,
    e.applied, EXISTS(SELECT 1 FROM pending_effects AS p WHERE p.session_id=e.session_id AND p.id=e.id),
    (SELECT json_group_array(f.path) FROM (
        SELECT path FROM workspace_edit_files WHERE edit_id=e.id ORDER BY position
    ) AS f)";

impl Store {
    pub async fn saved_edits(&self, session: Uuid, limit: u32) -> Result<Vec<SavedEdit>> {
        self.search_saved_edits(session, String::new(), limit).await
    }

    pub async fn search_saved_edits(
        &self,
        session: Uuid,
        search: String,
        limit: u32,
    ) -> Result<Vec<SavedEdit>> {
        self.read(move |db| {
            ensure!(
                super::session_exists(db, session)?,
                "session {session} does not exist"
            );
            let mut query = db.prepare(&format!(
                "SELECT {SUMMARY} FROM workspace_edits AS e WHERE e.session_id=?1
                 ORDER BY e.rowid DESC"
            ))?;
            let mut rows = query.query([session.to_string()])?;
            let mut entries = Vec::new();
            while entries.len() < limit as usize
                && let Some(row) = rows.next()?
            {
                let edit = read_entry(row)?;
                if search.is_empty() || edit.search_score(&search).is_some() {
                    entries.push(edit);
                }
            }
            Ok(entries)
        })
        .await
    }
}

impl SessionOwner<'_> {
    pub(crate) async fn edit_snapshot(&self, edit: Uuid) -> Result<EditSnapshot> {
        let session = self.id;
        self.store
            .read(move |db| {
                rewind::ensure_no_pending(db, session)?;
                load(db, session, edit)
            })
            .await
    }
}

fn load(db: &Connection, session: Uuid, edit: Uuid) -> Result<EditSnapshot> {
    let id = edit.to_string();
    let mut query = db.prepare(&format!(
        "SELECT {SUMMARY}, e.root_identity, e.batch FROM workspace_edits AS e
         WHERE e.session_id=?1 AND e.id=?2"
    ))?;
    let mut rows = query.query(params![session.to_string(), &id])?;
    let row = rows
        .next()?
        .with_context(|| format!("no saved edit {edit} in session {session}"))?;
    let entry = read_entry(row)?;
    let root_identity = row.get(9)?;
    let batch: String = row.get(10)?;
    let batch = Uuid::parse_str(&batch)?;
    let mut files = db.prepare(
        "SELECT path, original, original_mode, replacement_digest, replacement_mode
                               FROM workspace_edit_files WHERE edit_id=?1 ORDER BY position",
    )?;
    let mut rows = files.query([id])?;
    let mut files = Vec::new();
    while let Some(row) = rows.next()? {
        let original: Option<String> = row.get(1)?;
        let digest: Option<String> = row.get(3)?;
        files.push(SavedFile {
            path: PathBuf::from(row.get::<_, String>(0)?),
            original: original
                .map(|text| -> rusqlite::Result<_> {
                    Ok(SavedText {
                        text,
                        mode: row.get(2)?,
                    })
                })
                .transpose()?,
            replacement: digest
                .map(|digest| -> rusqlite::Result<_> {
                    Ok(FileStamp {
                        digest,
                        mode: row.get(4)?,
                    })
                })
                .transpose()?,
        });
    }
    ensure!(
        files.len() == entry.paths as usize,
        "saved edit has an incomplete file list"
    );
    Ok(EditSnapshot {
        entry,
        root_identity,
        batch,
        files,
    })
}

fn read_entry(row: &Row<'_>) -> Result<SavedEdit> {
    let id: String = row.get(0)?;
    let restored_at: Option<String> = row.get(5)?;
    let pending: bool = row.get(7)?;
    let applied: bool = row.get(6)?;
    let state = if restored_at.is_some() {
        EditState::Restored
    } else if pending {
        EditState::Pending
    } else if applied {
        EditState::Applied
    } else {
        EditState::Unconfirmed
    };
    Ok(SavedEdit {
        id: Uuid::parse_str(&id)?,
        workspace: PathBuf::from(row.get::<_, String>(1)?),
        paths: row.get(2)?,
        file_paths: serde_json::from_str(&row.get::<_, String>(8)?)?,
        bytes: row.get(3)?,
        created_at: row.get(4)?,
        restored_at,
        state,
    })
}

fn retention(db: &Connection, session: &str, id: &str) -> Result<Option<(u32, u32)>> {
    Ok(db
        .query_row(
            "SELECT max_entries, max_bytes FROM workspace_edits WHERE session_id=?1 AND id=?2",
            [session, id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}
