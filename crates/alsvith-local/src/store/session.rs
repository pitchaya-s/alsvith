use std::{fmt, sync::Arc};

use alsvith_core::{Event, Message};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use uuid::Uuid;

use super::{
    SESSION_TITLE, SessionLease, SessionPreset, Store, display_title,
    events::{
        history_from_events, latest_checkpoint, read_recent_events, read_recent_events_between,
        restored_edits,
    },
    presets, session_exists,
    transcript::active_view,
};

const MODEL_HISTORY_BYTES: usize = 16 * 1024 * 1024;
const DISPLAY_HISTORY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Eq, PartialEq, Serialize)]
pub struct PendingEffect {
    pub id: Uuid,
    pub description: String,
}

pub(crate) struct RecoveryHistory {
    pub before: i64,
    pub settled_intents: Vec<Uuid>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ResumeBlocker {
    Active,
    ScopeMismatch {
        model: String,
        workspace: Option<String>,
    },
    PendingEffect(PendingEffect),
}

impl fmt::Display for ResumeBlocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Active => write!(f, "This session is active in another client"),
            Self::ScopeMismatch { model, workspace } => {
                write!(
                    f,
                    "Session scope differs. Reopen with the original connection and model {model}"
                )?;
                match workspace {
                    Some(path) => write!(
                        f,
                        " and workspace {path}. Use the original workspace sharing setting."
                    ),
                    None => write!(f, " in personal mode"),
                }
            }
            Self::PendingEffect(effect) => write!(
                f,
                "Effect {} may have run ({}). Inspect the trace and acknowledge the effect to resume.",
                effect.id, effect.description
            ),
        }
    }
}

pub struct SessionHistory {
    pub state: SessionState,
    pub events: Vec<Event>,
    pub edit_previews: std::collections::BTreeMap<Uuid, String>,
}

pub struct SessionState {
    pub title: String,
    pub archived: bool,
    pub imported: bool,
    pub resume_blocker: Option<ResumeBlocker>,
    pub queued: u32,
    pub preset: Option<SessionPreset>,
    pub conversation_view: Option<Uuid>,
}

/// Owns the exclusive journal and admission lease for a particular session.
pub struct SessionOwner<'a> {
    pub(super) store: &'a Store,
    pub(crate) id: Uuid,
    pub(super) lease: Arc<SessionLease>,
}

impl Store {
    pub(crate) async fn session_has_scope(
        &self,
        session: Uuid,
        scope: String,
        workspace: Option<String>,
    ) -> Result<bool> {
        self.read(move |database| {
            Ok(database.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE id = ?1 AND scope = ?2 AND workspace IS ?3)",
                params![session.to_string(), scope, workspace],
                |row| row.get(0),
            )?)
        })
        .await
    }

    pub fn acquire_session(&self, id: Uuid) -> Result<SessionOwner<'_>> {
        self.try_acquire_session(id)?
            .with_context(|| format!("session {id} is already active"))
    }

    pub(crate) fn try_acquire_session(&self, id: Uuid) -> Result<Option<SessionOwner<'_>>> {
        Ok(self.try_lock_session(id)?.map(|lease| SessionOwner {
            store: self,
            id,
            lease: Arc::new(lease),
        }))
    }
}

impl SessionOwner<'_> {
    pub async fn open(
        &self,
        resume: bool,
        scope: String,
        model: String,
        workspace: Option<String>,
    ) -> Result<Vec<Message>> {
        Ok(self
            .open_history(resume, scope, model, workspace, false, None)
            .await?
            .messages
            .into_iter()
            .map(|record| record.message)
            .collect())
    }

    pub(crate) async fn open_history(
        &self,
        resume: bool,
        scope: String,
        model: String,
        workspace: Option<String>,
        use_checkpoint: bool,
        recovery: Option<RecoveryHistory>,
    ) -> Result<alsvith_core::RunHistory> {
        let session = self.id;
        if !resume {
            let lease = self.lease.clone();
            self.store
                .write(move |database| {
                    let _lease = lease;
                    database.execute(
                    "INSERT INTO sessions (id, scope, model, workspace) VALUES (?1, ?2, ?3, ?4)",
                    params![session.to_string(), scope, model, workspace],
                )?;
                    Ok(())
                })
                .await?;
            return Ok(alsvith_core::RunHistory::default());
        }
        self.store
            .read(move |database| {
                let stored = StoredSession::load(database, session)?;
                let before = recovery.as_ref().map(|recovery| recovery.before);
                let settling = recovery
                    .as_ref()
                    .map_or(&[][..], |recovery| recovery.settled_intents.as_slice());
                if let Some(blocker) = stored.resume_blocker(
                    database,
                    session,
                    &scope,
                    workspace.as_deref(),
                    settling,
                )? {
                    bail!("{blocker}");
                }
                let checkpoint = if use_checkpoint {
                    latest_checkpoint(database, session)?.filter(|checkpoint| {
                        before.is_none_or(|seq| checkpoint.through_sequence < seq)
                    })
                } else {
                    None
                };
                let after = checkpoint
                    .as_ref()
                    .map_or(0, |value| value.through_sequence);
                let events = read_recent_events_between(
                    database,
                    session,
                    after,
                    before,
                    MODEL_HISTORY_BYTES,
                )?;
                let restored = events
                    .first()
                    .and_then(|event| event.sequence)
                    .map(|first| restored_edits(database, session, first))
                    .transpose()?
                    .unwrap_or_default();
                Ok(alsvith_core::RunHistory {
                    messages: history_from_events(events, &restored),
                    checkpoint,
                })
            })
            .await
    }
}

impl Store {
    /// Browses the recent recorded events and checks resume eligibility in one read snapshot.
    /// A future submission checks eligibility again under its session lease.
    pub async fn session_history(
        &self,
        session: Uuid,
        scope: String,
        workspace: Option<String>,
    ) -> Result<SessionHistory> {
        let store = self.clone();
        self.read(move |database| {
            let state =
                store.read_session_state(database, session, &scope, workspace.as_deref())?;
            let events = read_recent_events(database, session, DISPLAY_HISTORY_BYTES)?;
            let edit_previews =
                super::transcript::missing_edit_previews(database, session, &events)?;
            Ok(SessionHistory {
                state,
                events,
                edit_previews,
            })
        })
        .await
    }

    pub(crate) async fn session_state(
        &self,
        session: Uuid,
        scope: String,
        workspace: Option<String>,
    ) -> Result<SessionState> {
        let store = self.clone();
        self.read(move |db| store.read_session_state(db, session, &scope, workspace.as_deref()))
            .await
    }

    fn read_session_state(
        &self,
        db: &Connection,
        session: Uuid,
        scope: &str,
        workspace: Option<&str>,
    ) -> Result<SessionState> {
        let stored = StoredSession::load(db, session)?;
        let mut resume_blocker = stored.resume_blocker(db, session, scope, workspace, &[])?;
        if !matches!(resume_blocker, Some(ResumeBlocker::ScopeMismatch { .. }))
            && self.try_lock_session(session)?.is_none()
        {
            resume_blocker = Some(ResumeBlocker::Active);
        }
        let key = session.to_string();
        Ok(SessionState {
            title: display_title(&stored.title),
            archived: stored.archived,
            imported: stored.imported,
            resume_blocker,
            queued: super::queue::queued_count(db, &key)?,
            preset: presets::read(db, &key)?,
            conversation_view: active_view(db, &key)?,
        })
    }

    pub async fn pending_effects(&self, session: Uuid) -> Result<Vec<PendingEffect>> {
        self.read(move |database| {
            ensure!(
                session_exists(database, session)?,
                "session {session} does not exist"
            );
            read_pending_effects(database, session, -1)
        })
        .await
    }
}

struct StoredSession {
    scope: String,
    model: String,
    workspace: Option<String>,
    title: String,
    archived: bool,
    imported: bool,
}

impl StoredSession {
    fn load(database: &Connection, session: Uuid) -> Result<Self> {
        database
            .query_row(
                &format!("SELECT s.scope, s.model, s.workspace, {SESSION_TITLE},
                     EXISTS(SELECT 1 FROM session_organization WHERE session_id=s.id AND archived_at IS NOT NULL),
                     EXISTS(SELECT 1 FROM session_imports WHERE session_id=s.id)
                     FROM sessions s WHERE s.id = ?1"),
                [session.to_string()],
                |row| Ok(Self {
                    scope: row.get(0)?,
                    model: row.get(1)?,
                    workspace: row.get(2)?,
                    title: row.get(3)?,
                    archived: row.get(4)?,
                    imported: row.get(5)?,
                }),
            )
            .optional()?
            .with_context(|| format!("session {session} does not exist"))
    }

    fn resume_blocker(
        &self,
        database: &Connection,
        session: Uuid,
        scope: &str,
        workspace: Option<&str>,
        settling: &[Uuid],
    ) -> Result<Option<ResumeBlocker>> {
        if self.scope != scope || self.workspace.as_deref() != workspace {
            return Ok(Some(ResumeBlocker::ScopeMismatch {
                model: self.model.clone(),
                workspace: self.workspace.clone(),
            }));
        }
        Ok(
            read_pending_effects(database, session, settling.len() as i64 + 1)?
                .into_iter()
                .find(|effect| !settling.contains(&effect.id))
                .map(ResumeBlocker::PendingEffect),
        )
    }
}

fn read_pending_effects(
    database: &Connection,
    session: Uuid,
    limit: i64,
) -> Result<Vec<PendingEffect>> {
    let mut statement = database.prepare(
        "SELECT id, description FROM pending_effects WHERE session_id = ?1 ORDER BY id LIMIT ?2",
    )?;
    let rows = statement.query_map(params![session.to_string(), limit], |row| {
        Ok((row.get::<_, String>(0)?, row.get(1)?))
    })?;
    rows.map(|row| {
        let (id, description) = row?;
        Ok(PendingEffect {
            id: Uuid::parse_str(&id)?,
            description,
        })
    })
    .collect()
}
