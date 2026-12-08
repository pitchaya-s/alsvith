use anyhow::{Result, ensure};
use rusqlite::{Connection, Row, TransactionBehavior, params};
use serde::Serialize;
use uuid::Uuid;

use crate::session::{ImportedHistory, SessionEdit, SessionOrganization};

use super::{Store, session_exists};

#[derive(Debug, Serialize)]
pub struct SessionDetails {
    #[serde(flatten)]
    pub organization: SessionOrganization,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imported: Option<ImportedHistory>,
}

impl Store {
    pub async fn session_details(&self, id: Uuid) -> Result<SessionDetails> {
        self.read(move |database| {
            ensure!(session_exists(database, id)?, "session {id} does not exist");
            let key = id.to_string();
            Ok(SessionDetails {
                organization: load(database, &key)?,
                imported: super::bundle::read_origin(database, &key)?,
            })
        })
        .await
    }

    pub async fn session_organization(&self, id: Uuid) -> Result<SessionOrganization> {
        self.read(move |database| {
            ensure!(session_exists(database, id)?, "session {id} does not exist");
            load(database, &id.to_string())
        })
        .await
    }

    pub async fn organize_session(
        &self,
        id: Uuid,
        expected: Option<SessionOrganization>,
        edit: SessionEdit,
    ) -> Result<SessionOrganization> {
        self.write(move |database| {
            let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(
                session_exists(&transaction, id)?,
                "session {id} does not exist"
            );
            let id = id.to_string();
            let previous = load(&transaction, &id)?;
            ensure!(
                expected
                    .as_ref()
                    .is_none_or(|expected| expected == &previous),
                "conversation details changed. Reopen the editor to see the saved details"
            );
            let mut next = previous.clone();
            let now = transaction.query_row("SELECT CURRENT_TIMESTAMP", [], |row| row.get(0))?;
            edit.apply(&mut next, now)?;
            if next != previous {
                write(&transaction, &id, &next)?;
            }
            transaction.commit()?;
            Ok(next)
        })
        .await
    }
}

pub(super) fn load(database: &Connection, id: &str) -> Result<SessionOrganization> {
    let mut statement = database.prepare(
        "SELECT title, folder, tags, archived_at FROM session_organization WHERE session_id = ?1",
    )?;
    let mut rows = statement.query([id])?;
    rows.next()?
        .map_or_else(|| Ok(SessionOrganization::default()), |row| read(row, 0))
}

pub(super) fn write(database: &Connection, id: &str, details: &SessionOrganization) -> Result<()> {
    let tags = serde_json::to_string(&details.tags)?;
    database.execute(
        "INSERT INTO session_organization (session_id, title, folder, tags, archived_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id) DO UPDATE SET title=excluded.title, folder=excluded.folder,
             tags=excluded.tags, archived_at=excluded.archived_at",
        params![id, details.title, details.folder, tags, details.archived_at],
    )?;
    Ok(())
}

pub(super) fn read(row: &Row<'_>, start: usize) -> Result<SessionOrganization> {
    let tags: Option<String> = row.get(start + 2)?;
    Ok(SessionOrganization {
        title: row.get(start)?,
        folder: row.get(start + 1)?,
        tags: tags
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default(),
        archived_at: row.get(start + 3)?,
    })
}

pub(super) fn inherit(database: &Connection, source: &str, child: &str) -> Result<()> {
    database.execute(
        "INSERT INTO session_organization (session_id, folder, tags)
         SELECT ?2, folder, tags FROM session_organization
         WHERE session_id = ?1 AND (folder IS NOT NULL OR tags <> '[]')",
        params![source, child],
    )?;
    Ok(())
}
