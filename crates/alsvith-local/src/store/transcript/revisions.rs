use std::collections::HashSet;

use alsvith_core::{Event, EventBody};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::store::{SessionOwner, Store, journal::record_event, session_exists};

use super::{
    ForkDraft, ForkPoint, fork_draft, settled_turns,
    turns::{SettledTurn, turns_in_view},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ConversationTarget {
    Before { sequence: i64 },
    Saved { view: Uuid },
}

#[derive(Debug, Serialize)]
pub struct SavedConversationView {
    pub id: Uuid,
    pub label: String,
    pub closed_through: i64,
    pub created_at: String,
}

#[derive(Serialize)]
pub struct ConversationPreview {
    pub session: Uuid,
    pub target: ConversationTarget,
    pub label: String,
    pub leaving: usize,
    pub returning: usize,
    pub earlier_prompt: Option<ForkPoint>,
    pub last_prompt: Option<ForkPoint>,
    pub draft: Option<ForkDraft>,
    pub confirmation: String,
}

#[derive(Serialize)]
pub struct ConversationReceipt {
    pub session: Uuid,
    pub view: Uuid,
    pub preserved: Uuid,
    pub leaving: usize,
    pub returning: usize,
    pub draft: Option<ForkDraft>,
}

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct ConversationSelection {
    pub target: ConversationTarget,
    confirmation: String,
}

impl ConversationPreview {
    pub(crate) fn selection(&self) -> ConversationSelection {
        ConversationSelection {
            target: self.target,
            confirmation: self.confirmation.clone(),
        }
    }
}

pub(in crate::store) struct Revision {
    pub preview: ConversationPreview,
    current: Option<Uuid>,
    source: Option<Uuid>,
    through: i64,
    tip: i64,
}

impl Store {
    pub async fn conversation_views(
        &self,
        session: Uuid,
        limit: u32,
    ) -> Result<Vec<SavedConversationView>> {
        self.read(move |db| {
            ensure!(
                session_exists(db, session)?,
                "session {session} does not exist"
            );
            let mut statement = db.prepare(
                "SELECT id, label, closed_through, created_at FROM conversation_views
                 WHERE session_id = ?1 AND closed_through IS NOT NULL
                 ORDER BY opened_at DESC LIMIT ?2",
            )?;
            let mut rows = statement.query(params![session.to_string(), limit])?;
            let mut saved = Vec::new();
            while let Some(row) = rows.next()? {
                saved.push(SavedConversationView {
                    id: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                    label: row.get(1)?,
                    closed_through: row.get(2)?,
                    created_at: row.get(3)?,
                });
            }
            Ok(saved)
        })
        .await
    }

    pub async fn preview_conversation(
        &self,
        session: Uuid,
        target: ConversationTarget,
    ) -> Result<ConversationPreview> {
        self.read(move |db| Ok(Revision::inspect(db, session, target, None)?.preview))
            .await
    }

    pub async fn revise_conversation(
        &self,
        session: Uuid,
        target: ConversationTarget,
        confirmation: String,
    ) -> Result<ConversationReceipt> {
        self.acquire_session(session)?
            .revise_conversation(ConversationSelection {
                target,
                confirmation,
            })
            .await
    }
}

impl SessionOwner<'_> {
    pub(crate) async fn revise_conversation(
        &self,
        selection: ConversationSelection,
    ) -> Result<ConversationReceipt> {
        let lease = self.lease.clone();
        let session = self.id;
        self.store
            .write(move |database| {
                let _lease = lease;
                let transaction =
                    database.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let revision = Revision::inspect(&transaction, session, selection.target, None)?;
                revision.require_selection(&selection)?;
                let receipt = revision.publish(&transaction)?;
                transaction.commit()?;
                Ok(receipt)
            })
            .await
    }
}

pub(in crate::store) fn active_view(db: &Connection, session: &str) -> Result<Option<Uuid>> {
    let id: Option<String> = db
        .query_row(
            "SELECT id FROM conversation_views WHERE session_id = ?1 AND closed_through IS NULL",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    id.map(|id| Uuid::parse_str(&id))
        .transpose()
        .map_err(Into::into)
}

impl Revision {
    pub(in crate::store) fn inspect(
        db: &Connection,
        session: Uuid,
        target: ConversationTarget,
        pending: Option<Uuid>,
    ) -> Result<Self> {
        let key = session.to_string();
        ensure!(
            session_exists(db, session)?,
            "session {session} does not exist"
        );
        ensure_settled(db, &key, pending)?;
        let current = active_view(db, &key)?;
        let tip: i64 = db.query_row(
            "SELECT coalesce(max(seq), 0) FROM events WHERE session_id = ?1",
            [&key],
            |row| row.get(0),
        )?;
        let active = settled_turns(db, session, None)?;
        let (source, through, label, earlier_prompt, draft, leaving, returning, last_prompt) =
            match target {
                ConversationTarget::Before { sequence } => {
                    let index = active
                        .iter()
                        .position(|turn| turn.point.sequence == sequence)
                        .with_context(|| format!("event {sequence} is not a settled user turn in the active conversation"))?;
                    let turn = &active[index];
                    (
                        current,
                        turn.start - 1,
                        format!("Before event {sequence} · {}", turn.point.prompt),
                        Some(turn.point.clone()),
                        Some(fork_draft(db, &key, turn)?),
                        active.len() - index,
                        0,
                        last_prompt(&active[..index]),
                    )
                }
                ConversationTarget::Saved { view } => {
                    let (through, label): (i64, String) = db
                        .query_row(
                            "SELECT closed_through, label FROM conversation_views
                             WHERE session_id = ?1 AND id = ?2 AND closed_through IS NOT NULL",
                            params![key, view.to_string()],
                            |row| Ok((row.get(0)?, row.get(1)?)),
                        )
                        .optional()?
                        .context("saved conversation view does not belong to this session")?;
                    let saved = turns_in_view(db, session, view, through)?;
                    let retained = common_turns(&active, &saved);
                    (
                        Some(view),
                        through,
                        label,
                        None,
                        None,
                        active.len() - retained,
                        saved.len() - retained,
                        last_prompt(&saved),
                    )
                }
            };
        ensure!(through <= tip, "conversation view exceeds the journal");
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &(session, target, current, tip, through))?;
        Ok(Self {
            preview: ConversationPreview {
                session,
                target,
                label,
                leaving,
                returning,
                earlier_prompt,
                last_prompt,
                draft,
                confirmation: format!("{:x}", hash.finalize()),
            },
            current,
            source,
            through,
            tip,
        })
    }

    pub(in crate::store) fn require_selection(
        &self,
        approved: &ConversationSelection,
    ) -> Result<()> {
        ensure!(
            approved.target == self.preview.target
                && approved.confirmation == self.preview.confirmation,
            "the conversation changed after review. Open a fresh preview"
        );
        Ok(())
    }

    pub(in crate::store) fn publish(self, tx: &Transaction<'_>) -> Result<ConversationReceipt> {
        let session = self.preview.session;
        let key = session.to_string();
        let preserved = match self.current {
            Some(current) => {
                let updated = tx.execute(
                    "UPDATE conversation_views SET closed_through = ?2
                     WHERE id = ?1 AND closed_through IS NULL",
                    params![current.to_string(), self.tip],
                )?;
                ensure!(updated == 1, "active conversation view disappeared");
                current
            }
            None => {
                let original = Uuid::new_v4();
                tx.execute(
                    "INSERT INTO conversation_views (id, session_id, label, opened_at, closed_through)
                     VALUES (?1, ?2, 'Original conversation', 0, ?3)",
                    params![original.to_string(), key, self.tip],
                )?;
                original
            }
        };
        let view = Uuid::new_v4();
        let opened = record_event(
            tx,
            Event {
                session_id: session,
                run_id: view,
                sequence: None,
                body: EventBody::ConversationRevised { view, preserved },
            },
        )?;
        ensure!(
            opened - 1 == self.tip,
            "conversation journal advanced during review"
        );
        let id = view.to_string();
        tx.execute(
            "INSERT INTO conversation_views (id, session_id, label, opened_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![id, key, self.preview.label, opened],
        )?;
        if let Some(source) = self.source {
            tx.execute(
                "INSERT INTO conversation_view_gaps (view_id, first, last)
                 SELECT ?1, first, min(last, ?3) FROM conversation_view_gaps
                 WHERE view_id = ?2 AND first <= ?3",
                params![id, source.to_string(), self.through],
            )?;
        }
        if self.through < self.tip {
            tx.execute(
                "INSERT INTO conversation_view_gaps (view_id, first, last) VALUES (?1, ?2, ?3)",
                params![id, self.through + 1, self.tip],
            )?;
        }
        Ok(ConversationReceipt {
            session,
            view,
            preserved,
            leaving: self.preview.leaving,
            returning: self.preview.returning,
            draft: self.preview.draft,
        })
    }
}

fn ensure_settled(db: &Connection, session: &str, pending: Option<Uuid>) -> Result<()> {
    let busy: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM turn_queue WHERE session_id = ?1
                         AND status IN ('queued', 'running', 'interrupted', 'needs_reconciliation'))
             OR EXISTS (SELECT 1 FROM pending_effects WHERE session_id = ?1 AND id IS NOT ?2)
             OR EXISTS (SELECT 1 FROM workspace_rewinds WHERE session_id = ?1 AND id IS NOT ?2)",
        params![session, pending.map(|id| id.to_string())],
        |row| row.get(0),
    )?;
    ensure!(
        !busy,
        "settle queued requests and outstanding effects before revising the conversation"
    );
    Ok(())
}

fn last_prompt(turns: &[SettledTurn]) -> Option<ForkPoint> {
    turns.last().map(|turn| turn.point.clone())
}

fn common_turns(original: &[SettledTurn], selected: &[SettledTurn]) -> usize {
    let starts: HashSet<_> = original.iter().map(|turn| turn.start).collect();
    selected
        .iter()
        .filter(|turn| starts.contains(&turn.start))
        .count()
}
