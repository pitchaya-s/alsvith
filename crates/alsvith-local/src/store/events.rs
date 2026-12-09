mod cursor;

use std::collections::HashSet;

use alsvith_core::{
    ContextCheckpoint, Event, EventBody, Message, RecordedMessage, SpendingHistory, SpendingSummary,
};
use anyhow::{Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use uuid::Uuid;

use super::{Store, session_exists};

pub(crate) use cursor::EventCursor;
pub(crate) use cursor::PAGE_SIZE;

const EVENT_PAGE_BYTES: usize = 2 * 1024 * 1024;
const RESTORATION_EVENT: &str = "(json_extract(body, '$.event') IN ('workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')
   OR (json_extract(body, '$.event') = 'effect_acknowledged' AND json_extract(body, '$.restored') = 1))";

#[derive(Clone, Copy)]
enum EventView {
    Journal,
    Conversation,
}

impl EventView {
    fn source(self) -> &'static str {
        match self {
            Self::Journal => "events",
            Self::Conversation => "conversation_events",
        }
    }
}

impl Store {
    pub async fn events(&self, session: Uuid) -> Result<Vec<Event>> {
        self.read(move |database| read_events(database, session))
            .await
    }

    pub async fn model_spending(&self, session: Uuid) -> Result<SpendingSummary> {
        self.read(move |database| {
            ensure!(session_exists(database, session)?, "session {session} does not exist");
            let mut history = SpendingHistory::default();
            let mut query = database.prepare(
                "SELECT body FROM events WHERE session_id = ?1
                    AND json_extract(body, '$.event') IN ('model_request_started', 'model_request_finished')
                 ORDER BY seq",
            )?;
            let mut rows = query.query([session.to_string()])?;
            while let Some(row) = rows.next()? {
                history.record(&serde_json::from_str(row.get_ref(0)?.as_str()?)?)?;
            }
            Ok(history.summary())
        }).await
    }

    /// Reads a bounded cursor page and releases the snapshot before returning it.
    pub async fn event_page(&self, session: Uuid, after: i64, limit: u32) -> Result<Vec<Event>> {
        self.read(move |database| {
            let mut events = Vec::new();
            visit_events(
                database,
                session,
                after,
                Some(limit),
                Some(EVENT_PAGE_BYTES),
                EventView::Journal,
                |event| {
                    events.push(event);
                    Ok(())
                },
            )?;
            Ok(events)
        })
        .await
    }

    /// Visits events in sequence order from one read snapshot. The cursor is exclusive.
    pub async fn visit_events<F>(
        &self,
        session: Uuid,
        after: i64,
        limit: Option<u32>,
        visitor: F,
    ) -> Result<()>
    where
        F: FnMut(Event) -> Result<()> + Send + 'static,
    {
        self.read(move |database| {
            visit_events(
                database,
                session,
                after,
                limit,
                None,
                EventView::Journal,
                visitor,
            )
        })
        .await
    }

    pub async fn visit_conversation_events<F>(&self, session: Uuid, visitor: F) -> Result<()>
    where
        F: FnMut(Event) -> Result<()> + Send + 'static,
    {
        self.read(move |database| {
            visit_events(
                database,
                session,
                0,
                None,
                None,
                EventView::Conversation,
                visitor,
            )
        })
        .await
    }
}

pub(super) fn read_events(database: &Connection, session: Uuid) -> Result<Vec<Event>> {
    read_events_after(database, session, 0)
}

pub(super) fn read_events_after(
    database: &Connection,
    session: Uuid,
    after: i64,
) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    visit_events(
        database,
        session,
        after,
        None,
        None,
        EventView::Journal,
        |event| {
            events.push(event);
            Ok(())
        },
    )?;
    Ok(events)
}

fn visit_events(
    database: &Connection,
    session: Uuid,
    after: i64,
    limit: Option<u32>,
    byte_limit: Option<usize>,
    view: EventView,
    mut visitor: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    ensure!(after >= 0, "event cursor must be nonnegative");
    ensure!(
        session_exists(database, session)?,
        "session {session} does not exist"
    );
    let source = view.source();
    let mut statement = database.prepare(&format!(
        "SELECT seq, body FROM {source} WHERE session_id = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
    ))?;
    let mut rows = statement.query(params![
        session.to_string(),
        after,
        limit.map_or(-1, i64::from)
    ])?;
    let mut used = 0usize;
    while let Some(row) = rows.next()? {
        let body = row.get_ref(1)?.as_str()?;
        let total = used.saturating_add(body.len());
        if used > 0 && byte_limit.is_some_and(|limit| total > limit) {
            break;
        }
        used = total;
        let mut event: Event = serde_json::from_str(body)?;
        event.sequence = Some(row.get(0)?);
        visitor(event)?;
    }
    Ok(())
}

pub(super) fn read_recent_events(
    database: &Connection,
    session: Uuid,
    limit: usize,
) -> Result<Vec<Event>> {
    read_recent_events_between(database, session, 0, None, limit)
}

pub(super) fn read_recent_events_between(
    database: &Connection,
    session: Uuid,
    after: i64,
    before: Option<i64>,
    limit: usize,
) -> Result<Vec<Event>> {
    let mut statement = database.prepare(
        "SELECT seq, body FROM conversation_events
         WHERE session_id = ?1 AND seq > ?2 AND seq < ?3 ORDER BY seq DESC",
    )?;
    let mut rows = statement.query(params![
        session.to_string(),
        after,
        before.unwrap_or(i64::MAX)
    ])?;
    let mut events = Vec::new();
    let mut kept = 0;
    let mut truncated = false;
    while let Some(row) = rows.next()? {
        let body = row.get_ref(1)?.as_str()?;
        if kept + body.len() > limit {
            truncated = true;
            break;
        }
        kept += body.len();
        let mut event: Event = serde_json::from_str(body)?;
        event.sequence = Some(row.get(0)?);
        events.push(event);
    }
    if truncated {
        if let Some(index) = events
            .iter()
            .rposition(|event| matches!(event.body, EventBody::UserMessage { .. }))
        {
            events.truncate(index + 1);
        } else {
            events.clear();
        }
    }
    events.reverse();
    Ok(events)
}

pub(super) fn latest_checkpoint(
    database: &Connection,
    session: Uuid,
) -> Result<Option<ContextCheckpoint>> {
    let Some((sequence, body)) = database
        .query_row(
            "SELECT seq, body FROM events WHERE session_id = ?1
         AND seq > coalesce((
             SELECT opened_at FROM conversation_views WHERE session_id = ?1 AND closed_through IS NULL
         ), 0)
         AND json_extract(body, '$.event') = 'context_checkpoint' ORDER BY seq DESC LIMIT 1",
            [session.to_string()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };
    let event: Event = serde_json::from_str(&body)?;
    let EventBody::ContextCheckpoint { checkpoint } = event.body else {
        bail!("invalid context checkpoint event");
    };
    let rewritten: bool = database.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM events
                   WHERE session_id = ?1 AND seq > ?2 AND {RESTORATION_EVENT})"
        ),
        params![session.to_string(), sequence],
        |row| row.get(0),
    )?;
    if rewritten {
        return Ok(None);
    }
    ensure!(
        checkpoint.first_sequence > 0
            && checkpoint.first_sequence <= checkpoint.through_sequence
            && checkpoint.through_sequence < sequence
            && checkpoint
                .previous_through_sequence
                .is_none_or(|prior| prior > 0 && prior < checkpoint.first_sequence)
            && !checkpoint.summary.trim().is_empty(),
        "invalid context checkpoint range"
    );
    Ok(Some(checkpoint))
}

pub(super) fn restored_edits(
    database: &Connection,
    session: Uuid,
    after: i64,
) -> Result<HashSet<Uuid>> {
    let mut statement = database.prepare(&format!(
        "SELECT body FROM events WHERE session_id = ?1 AND seq > ?2 AND {RESTORATION_EVENT} ORDER BY seq"
    ))?;
    let mut rows = statement.query(params![session.to_string(), after])?;
    let mut restored = HashSet::new();
    while let Some(row) = rows.next()? {
        let event: Event = serde_json::from_str(row.get_ref(0)?.as_str()?)?;
        match event.body {
            EventBody::EffectAcknowledged { id, restored: true } => {
                restored.insert(id);
            }
            EventBody::WorkspaceRewound { edits, .. }
            | EventBody::WorkspaceRestorationsInherited { edits } => restored.extend(edits),
            EventBody::WorkspaceRedone { edits, .. } => {
                for id in edits {
                    restored.remove(&id);
                }
            }
            _ => bail!("invalid workspace restoration event"),
        }
    }
    Ok(restored)
}

pub(super) fn record_inherited_restorations(
    transaction: &Transaction<'_>,
    session_id: Uuid,
    mut edits: Vec<Uuid>,
) -> Result<()> {
    if !edits.is_empty() {
        edits.sort_unstable();
        super::journal::record_event(
            transaction,
            Event {
                session_id,
                run_id: Uuid::new_v4(),
                sequence: None,
                body: EventBody::WorkspaceRestorationsInherited { edits },
            },
        )?;
    }
    Ok(())
}

/// Incomplete provider tool groups stay in the audit history and are omitted from inference.
pub(super) fn history_from_events(
    events: Vec<Event>,
    restored: &HashSet<Uuid>,
) -> Vec<RecordedMessage> {
    let mut history = Vec::new();
    let mut group = Vec::new();
    let mut pending = 0;
    for event in events {
        let recorded = |message| RecordedMessage {
            sequence: event.sequence,
            message,
        };
        match event.body {
            EventBody::UserMessage { text, images } => {
                group.clear();
                pending = 0;
                history.push(recorded(Message::User { text, images }));
            }
            EventBody::UserSteering { text, .. } => {
                group.clear();
                pending = 0;
                history.push(recorded(Message::user(text)));
            }
            EventBody::ModelFinished { response, .. } => {
                group.clear();
                pending = response.calls.len();
                group.push(recorded(Message::Assistant { response }));
                if pending == 0 {
                    history.append(&mut group);
                }
            }
            EventBody::ToolFinished { id, mut result } if pending > 0 => {
                if id.is_some_and(|id| restored.contains(&id)) {
                    result.mark_restored();
                }
                group.push(recorded(Message::Tool { result }));
                pending -= 1;
                if pending == 0 {
                    history.append(&mut group);
                }
            }
            _ => {}
        }
    }
    history
}
