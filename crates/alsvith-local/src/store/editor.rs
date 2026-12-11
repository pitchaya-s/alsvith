use std::path::PathBuf;

use anyhow::Result;
use rusqlite::params;
use uuid::Uuid;

use super::{SESSION_TITLE, Store, display_title};

pub struct EditorSession {
    pub id: Uuid,
    pub cwd: PathBuf,
    pub title: String,
    pub updated_at: String,
}

impl Store {
    /// Checks whether a saved session can be opened directly in this editor workspace.
    pub async fn editor_session_at(&self, session: Uuid, workspace: String) -> Result<bool> {
        self.read(move |db| {
            Ok(db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions
                 WHERE id = ?1 AND workspace = ?2 AND scope NOT LIKE '[%')",
                params![session.to_string(), workspace],
                |row| row.get(0),
            )?)
        })
        .await
    }

    /// Active workspace conversations that the editor can open with a working directory.
    pub async fn editor_sessions(
        &self,
        workspace: Option<String>,
        before: Option<(String, Uuid)>,
        limit: u32,
    ) -> Result<Vec<EditorSession>> {
        self.read(move |db| {
            let (before_time, before_id) = before.unzip();
            // Delegated conversations have a serialized tuple for their scope. They are
            // opened with their original parent and profile through the delegation commands.
            let mut query = db.prepare(&format!(
                "SELECT s.id, s.workspace, s.updated_at, {SESSION_TITLE}
                 FROM sessions s LEFT JOIN session_organization o ON o.session_id = s.id
                 WHERE s.workspace IS NOT NULL AND (?1 IS NULL OR s.workspace = ?1)
                   AND o.archived_at IS NULL AND s.scope NOT LIKE '[%'
                   AND (?2 IS NULL OR (s.updated_at, s.id) < (?2, ?3))
                 ORDER BY s.updated_at DESC, s.id DESC LIMIT ?4"
            ))?;
            let mut rows = query.query(params![
                workspace,
                before_time,
                before_id.map(|id| id.to_string()),
                limit
            ])?;
            let mut sessions = Vec::new();
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let path: String = row.get(1)?;
                let title: String = row.get(3)?;
                sessions.push(EditorSession {
                    id: Uuid::parse_str(&id)?,
                    cwd: PathBuf::from(path),
                    title: display_title(&title),
                    updated_at: row.get(2)?,
                });
            }
            Ok(sessions)
        })
        .await
    }
}
