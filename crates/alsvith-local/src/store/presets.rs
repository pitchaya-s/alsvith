use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use alsvith_core::ReasoningEffort;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{config::skills::Overrides as SkillOverrides, mcp::ServerSelection};

use super::{Store, queue::queued_count};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionPreset {
    pub profile: String,
    pub agent: Option<String>,
    pub policy: Option<String>,
    pub effort: Option<ReasoningEffort>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub disabled_tools: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "SkillOverrides::is_empty")]
    pub skill_overrides: SkillOverrides,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, ServerSelection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SessionTarget>,
}

/// The saved selection used to resolve a conversation's scope from current settings.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionTarget {
    pub connection: String,
    pub model: String,
    pub workspace: Option<PathBuf>,
    pub share_workspace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discovered_context_window: Option<usize>,
}

impl Store {
    pub async fn session_preset(&self, session: Uuid) -> Result<Option<SessionPreset>> {
        self.read(move |database| {
            ensure!(
                super::session_exists(database, session)?,
                "session {session} does not exist"
            );
            read(database, &session.to_string())
        })
        .await
    }

    pub(crate) async fn replace_session_preset(
        &self,
        session: Uuid,
        scope: String,
        expected: Option<SessionPreset>,
        preset: SessionPreset,
        require_empty_queue: bool,
    ) -> Result<()> {
        self.write(move |database| {
            let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let session = session.to_string();
            let actual_scope: String = transaction
                .query_row(
                    "SELECT scope FROM sessions WHERE id = ?1",
                    [&session],
                    |row| row.get(0),
                )
                .optional()?
                .with_context(|| format!("session {session} does not exist"))?;
            ensure!(
                actual_scope == scope,
                "session destination or workspace differs"
            );
            ensure!(
                read(&transaction, &session)? == expected,
                "saved preset changed in another client. Reopen the session before changing it"
            );
            if require_empty_queue {
                ensure!(
                    queued_count(&transaction, &session)? == 0,
                    "settle the queue before changing this preset"
                );
            }
            write(&transaction, &session, &preset)?;
            transaction.commit()?;
            Ok(())
        })
        .await
    }
}

pub(super) fn read(database: &Connection, session: &str) -> Result<Option<SessionPreset>> {
    let saved: Option<String> = database
        .query_row(
            "SELECT preset FROM session_presets WHERE session_id = ?1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    saved
        .map(|saved| serde_json::from_str(&saved).context("decode saved session preset"))
        .transpose()
}

pub(super) fn write(database: &Connection, session: &str, preset: &SessionPreset) -> Result<()> {
    database.execute(
        "INSERT INTO session_presets (session_id, preset) VALUES (?1, ?2)
         ON CONFLICT(session_id) DO UPDATE SET preset = excluded.preset",
        params![session, serde_json::to_string(preset)?],
    )?;
    Ok(())
}
