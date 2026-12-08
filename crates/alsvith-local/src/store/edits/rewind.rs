mod publication;
mod redo;

use std::{collections::HashMap, path::PathBuf};

use alsvith_core::{Effect, Event, EventBody, Status};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::{
    config::EditHistory,
    store::{
        ConversationPreview, ConversationSelection, ConversationTarget, ForkPoint, SessionOwner,
        Store,
        transcript::{Revision, settled_turns},
    },
};

use super::{EditSnapshot, EditState, load};

pub(crate) use redo::RedoSnapshot;
pub(in crate::store) use redo::{
    invalidate_abandoned_rewind, invalidate_after_workspace_edit, prune_redos,
};

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct PendingRewind {
    pub id: Uuid,
    pub before: i64,
    pub edit_ids: Vec<Uuid>,
    pub batches: Vec<Uuid>,
    pub redo: bool,
    pub conversation: Option<ConversationSelection>,
}

impl PendingRewind {
    pub(crate) fn command(&self, session: Uuid) -> String {
        if self.redo {
            format!("alsvth sessions redo {session}")
        } else {
            let scope = if self.conversation.is_some() {
                " --conversation"
            } else {
                ""
            };
            format!(
                "alsvth sessions rewind {session} --before {}{scope}",
                self.before
            )
        }
    }
}

pub(crate) struct RewindSnapshot {
    pub edits: Vec<EditSnapshot>,
    pub pending: Option<PendingRewind>,
    pub conversation: Option<ConversationPreview>,
}

#[derive(Clone)]
pub(crate) struct Rewind {
    pub before: i64,
    pub edit_ids: Vec<Uuid>,
    pub pending: Option<PendingRewind>,
    pub recovery_files: Vec<PathBuf>,
    pub redo: Option<Uuid>,
    pub limits: EditHistory,
    pub conversation: Option<ConversationSelection>,
}

impl Store {
    pub async fn rewind_points(&self, session: Uuid, conversation: bool) -> Result<Vec<ForkPoint>> {
        self.read(move |db| {
            let inherited = inherited_through(db, session)?;
            let pending = read_pending(db, session)?;
            if let Some(pending) = &pending {
                ensure_pending_target(
                    pending,
                    session,
                    !pending.redo && pending.conversation.is_some() == conversation,
                )?;
            }
            let Some(latest_start) = observations(db, session, inherited, conversation)?
                .into_iter()
                .rev()
                .find(|edit| {
                    !edit.restored && (edit.unresolved() || edit.status == Some(Status::Completed))
                })
                .map(|edit| edit.sequence)
            else {
                return Ok(Vec::new());
            };
            Ok(settled_turns(db, session, None)?
                .into_iter()
                .rev()
                .map(|turn| turn.point)
                .filter(|point| {
                    (conversation || point.sequence > inherited)
                        && point.sequence < latest_start
                        && pending
                            .as_ref()
                            .is_none_or(|pending| pending.before == point.sequence)
                })
                .collect())
        })
        .await
    }
}

impl SessionOwner<'_> {
    pub(crate) async fn rewind_snapshot(
        &self,
        before: i64,
        conversation: bool,
    ) -> Result<RewindSnapshot> {
        let session = self.id;
        self.store
            .read(move |db| {
                let inherited = inherited_through(db, session)?;
                ensure!(
                    conversation || before > inherited,
                    "choose a locally recorded turn after sequence {inherited}"
                );
                let pending = read_pending(db, session)?;
                if let Some(pending) = &pending {
                    ensure_pending_target(pending, session,
                        !pending.redo && pending.before == before && pending.conversation.is_some() == conversation,
                    )?;
                }
                let turn = settled_turns(db, session, None)?
                    .into_iter()
                    .find(|turn| turn.point.sequence == before)
                    .context("choose the sequence of a settled user turn")?;
                let ids = applied_edits(db, session, turn.start.max(inherited), conversation)?;
                ensure!(!ids.is_empty(), "no applied workspace edits from this turn onward");
                if let Some(pending) = &pending {
                    ensure!(
                        pending.edit_ids == ids,
                        "the saved inputs for pending rewind {} have changed",
                        pending.id
                    );
                }
                let edits = ids
                    .into_iter()
                    .map(|id| {
                        let snapshot = load(db, session, id).with_context(|| {
                            format!("workspace edit {id} has no retained snapshot. Choose a later turn")
                        })?;
                        ensure!(
                            snapshot.entry.state == EditState::Applied,
                            "workspace edit {id} is unresolved. Inspect it with alsvth sessions edits {session}"
                        );
                        Ok(snapshot)
                    })
                    .collect::<Result<_>>()?;
                let conversation = preview_conversation_leg(
                    db, session, pending.as_ref(),
                    conversation.then_some(ConversationTarget::Before { sequence: before }),
                )?;
                Ok(RewindSnapshot { edits, pending, conversation })
            })
            .await
    }
}

pub(super) fn ensure_no_pending(db: &Connection, session: Uuid) -> Result<()> {
    if let Some(pending) = read_pending(db, session)? {
        ensure_pending_target(&pending, session, false)?;
    }
    Ok(())
}

pub(in crate::store) fn ensure_conversation_available(
    db: &Connection,
    session: Uuid,
) -> Result<()> {
    if let Some(pending) = pending_conversation(db, session)? {
        ensure_pending_target(&pending, session, false)?;
    }
    Ok(())
}

pub(in crate::store) fn pending_conversation(
    db: &Connection,
    session: Uuid,
) -> Result<Option<PendingRewind>> {
    Ok(read_pending(db, session)?.filter(|pending| pending.conversation.is_some()))
}

fn ensure_pending_target(pending: &PendingRewind, session: Uuid, matches: bool) -> Result<()> {
    ensure!(
        matches,
        "workspace revision {} is pending. Preview it with {}",
        pending.id,
        pending.command(session)
    );
    Ok(())
}

fn inherited_through(db: &Connection, session: Uuid) -> Result<i64> {
    db.query_row(
        "SELECT max(coalesce(s.parent_sequence, 0), coalesce(i.through_sequence, 0))
         FROM sessions AS s LEFT JOIN session_imports AS i ON i.session_id = s.id
         WHERE s.id = ?1",
        [session.to_string()],
        |row| row.get(0),
    )
    .optional()?
    .with_context(|| format!("session {session} does not exist"))
}

fn read_pending(db: &Connection, session: Uuid) -> Result<Option<PendingRewind>> {
    let row = db
        .query_row(
            "SELECT w.id, w.before_sequence, w.edit_ids, w.batches, r.rewind_sequence IS NOT NULL, c.selection
             FROM workspace_rewinds AS w LEFT JOIN workspace_redos AS r
                 ON r.session_id = w.session_id AND r.id = w.id
             LEFT JOIN workspace_rewind_conversations AS c ON c.session_id = w.session_id
             WHERE w.session_id = ?1",
            [session.to_string()],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;
    row.map(|(id, before, edit_ids, batches, redo, conversation)| {
        Ok(PendingRewind {
            id: Uuid::parse_str(&id)?,
            before,
            edit_ids: serde_json::from_str(&edit_ids)?,
            batches: serde_json::from_str(&batches)?,
            redo,
            conversation: conversation
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?,
        })
    })
    .transpose()
}

fn preview_conversation_leg(
    db: &Connection,
    session: Uuid,
    pending: Option<&PendingRewind>,
    target: Option<ConversationTarget>,
) -> Result<Option<ConversationPreview>> {
    if let Some(pending) = pending {
        ensure!(
            pending
                .conversation
                .as_ref()
                .map(|selection| selection.target)
                == target,
            "the conversation selection differs from the pending workspace revision"
        );
    }
    let Some(target) = target else {
        return Ok(None);
    };
    let revision = Revision::inspect(db, session, target, pending.map(|pending| pending.id))?;
    if let Some(approved) = pending.and_then(|pending| pending.conversation.as_ref()) {
        revision.require_selection(approved)?;
    }
    Ok(Some(revision.preview))
}

struct Observation {
    id: Uuid,
    sequence: i64,
    status: Option<Status>,
    uncertain: bool,
    restored: bool,
}

impl Observation {
    fn unresolved(&self) -> bool {
        self.uncertain || self.status.is_none()
    }
}

fn observations(
    db: &Connection,
    session: Uuid,
    after: i64,
    include_hidden: bool,
) -> Result<Vec<Observation>> {
    let mut statement = db.prepare(
        "SELECT e.seq, e.body FROM events e WHERE e.session_id = ?1 AND e.seq > ?2 AND
           (json_extract(body, '$.event') IN ('tool_finished', 'effect_acknowledged', 'workspace_rewound', 'workspace_redone')
            OR (json_extract(body, '$.event') = 'tool_started'
                AND json_extract(body, '$.plan.effect') = 'workspace_edit'
                AND (?3 OR EXISTS (SELECT 1 FROM conversation_events active
                                   WHERE active.session_id = e.session_id AND active.seq = e.seq))))
         ORDER BY e.seq",
    )?;
    let mut rows = statement.query(params![session.to_string(), after, include_hidden])?;
    let mut edits = Vec::<Observation>::new();
    let mut positions = HashMap::<Uuid, usize>::new();
    while let Some(row) = rows.next()? {
        let event: Event = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        match event.body {
            EventBody::ToolStarted { id, plan, .. } if plan.effect == Effect::WorkspaceEdit => {
                ensure!(
                    positions.insert(id, edits.len()).is_none(),
                    "duplicate edit intent {id}"
                );
                edits.push(Observation {
                    id,
                    sequence: row.get(0)?,
                    status: None,
                    uncertain: false,
                    restored: false,
                });
            }
            EventBody::ToolFinished {
                id: Some(id),
                result,
            } => {
                if let Some(&index) = positions.get(&id) {
                    let edit = &mut edits[index];
                    edit.status = Some(result.status);
                    edit.uncertain |= result.status == Status::Uncertain;
                }
            }
            EventBody::EffectAcknowledged { id, restored } => {
                if let Some(&index) = positions.get(&id) {
                    edits[index].restored |= restored;
                    edits[index].uncertain |= !restored;
                }
            }
            EventBody::WorkspaceRewound {
                edits: restored, ..
            } => {
                for id in restored {
                    if let Some(&index) = positions.get(&id) {
                        edits[index].restored = true;
                    }
                }
            }
            EventBody::WorkspaceRedone { edits: redone, .. } => {
                for id in redone {
                    if let Some(&index) = positions.get(&id) {
                        edits[index].restored = false;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(edits)
}

fn applied_edits(
    db: &Connection,
    session: Uuid,
    start: i64,
    include_hidden: bool,
) -> Result<Vec<Uuid>> {
    let mut applied = Vec::new();
    for edit in observations(db, session, start, include_hidden)? {
        if edit.restored {
            continue;
        }
        ensure!(
            !edit.unresolved(),
            "workspace edit {} has an uncertain outcome. Inspect it with alsvth sessions edits {session}",
            edit.id
        );
        if edit.status == Some(Status::Completed) {
            applied.push(edit.id);
        }
    }
    Ok(applied)
}
