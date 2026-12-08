use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use uuid::Uuid;

use crate::{
    automation::AutomationEvent,
    config::schedule::EventTrigger,
    store::{Store, goals},
};

// Event subscriptions have a cursor rather than a timestamp. The schedules
// table keeps its existing non-null next_due_ms constraint for active jobs.
pub(super) const WAITING: i64 = i64::MAX;

pub(super) const FIELDS: &str =
    "a.id, json_quote(a.kind), a.recorded_ms, a.session_id, a.request_id,
     a.journal_sequence, a.supervisor_id";

pub(super) const NEXT_EVENT: &str = "
    JOIN schedule_event_subscriptions b ON b.schedule_id = s.id
    JOIN automation_events a ON a.id = CASE
      WHEN b.session_filter IS NULL THEN (
        SELECT candidate.id FROM automation_events candidate
        WHERE candidate.scope = s.scope AND candidate.profile = s.profile
          AND candidate.kind = b.kind AND candidate.id > b.cursor
        ORDER BY candidate.id LIMIT 1
      )
      ELSE (
        SELECT candidate.id FROM automation_events candidate
        WHERE candidate.session_id = b.session_filter AND candidate.scope = s.scope
          AND candidate.profile = s.profile AND candidate.kind = b.kind AND candidate.id > b.cursor
        ORDER BY candidate.id LIMIT 1
      )
    END";

pub(super) fn subscribe(db: &Connection, schedule: &str, trigger: &EventTrigger) -> Result<()> {
    db.execute(
        "INSERT INTO schedule_event_subscriptions (schedule_id, kind, session_filter, cursor)
         VALUES (?1, ?2, ?3, (SELECT coalesce(max(id), 0) FROM automation_events))",
        params![
            schedule,
            trigger.event.as_str(),
            trigger.session.map(|id| id.to_string())
        ],
    )?;
    Ok(())
}

pub(super) fn pending_event(
    db: &Connection,
    schedule: &str,
    event: i64,
) -> Result<Option<AutomationEvent>> {
    Ok(db
        .query_row(
            &format!(
                "SELECT {FIELDS}
             FROM schedules s JOIN schedule_event_subscriptions b ON b.schedule_id = s.id
             JOIN automation_events a ON a.scope = s.scope AND a.profile = s.profile
                 AND a.kind = b.kind AND a.id > b.cursor
                 AND (b.session_filter IS NULL OR b.session_filter = a.session_id)
             WHERE s.id = ?1 AND a.id = ?2"
            ),
            params![schedule, event],
            |row| read_event(row, 0),
        )
        .optional()?)
}

pub(in crate::store) struct WorkflowEventSource {
    pub event: AutomationEvent,
    pub include_event: bool,
}

pub(super) fn acknowledge(
    db: &Connection,
    schedule: &str,
    sequence: i64,
    source: WorkflowEventSource,
) -> Result<()> {
    let event = source.event.id;
    db.execute(
        "INSERT INTO schedule_event_receipts (sequence, schedule_id, event_id, include_event)
         VALUES (?1, ?2, ?3, ?4)",
        params![sequence, schedule, event, source.include_event],
    )?;
    ensure!(
        db.execute(
            "UPDATE schedule_event_subscriptions SET cursor = ?2 WHERE schedule_id = ?1 AND cursor < ?2",
            params![schedule, event],
        )? == 1,
        "event delivery no longer matches the schedule cursor"
    );
    Ok(())
}

pub(in crate::store) fn workflow_event_source(
    db: &Connection,
    run: Uuid,
) -> Result<Option<WorkflowEventSource>> {
    Ok(db
        .query_row(
            &format!(
                "SELECT {FIELDS}, receipt.include_event FROM schedule_history h
             JOIN schedule_event_receipts receipt ON receipt.sequence = h.sequence
             JOIN automation_events a ON a.id = receipt.event_id
             WHERE h.workflow_run_id = ?1"
            ),
            [run.to_string()],
            |row| {
                Ok(WorkflowEventSource {
                    event: read_event(row, 0)?,
                    include_event: row.get(7)?,
                })
            },
        )
        .optional()?)
}

pub(super) fn read_event(row: &Row<'_>, column: usize) -> rusqlite::Result<AutomationEvent> {
    Ok(AutomationEvent {
        id: row.get(column)?,
        kind: goals::decode(row, column + 1)?,
        recorded_ms: row.get(column + 2)?,
        session_id: goals::optional_uuid(row, column + 3)?,
        request_id: goals::optional_uuid(row, column + 4)?,
        journal_sequence: row.get(column + 5)?,
        supervisor_id: goals::optional_uuid(row, column + 6)?,
    })
}

impl Store {
    pub async fn pending_schedule_events(
        &self,
        id: Uuid,
        limit: u16,
    ) -> Result<Vec<AutomationEvent>> {
        ensure!(limit > 0, "event limit must be positive");
        self.read(move |db| {
            let key = id.to_string();
            let session: Option<String> = db.query_row(
                "SELECT session_filter FROM schedule_event_subscriptions WHERE schedule_id = ?1",
                [&key],
                |row| row.get(0),
            ).optional()?.with_context(|| format!("schedule {id} has no event subscription"))?;
            let filter = if session.is_some() {
                "AND a.session_id = ?3"
            } else {
                ""
            };
            let mut query = db.prepare(&format!(
                "SELECT {FIELDS}
                 FROM schedules s JOIN schedule_event_subscriptions b ON b.schedule_id = s.id
                 JOIN automation_events a ON a.scope = s.scope AND a.profile = s.profile
                     AND a.kind = b.kind AND a.id > b.cursor
                 WHERE s.id = ?1 AND s.state IN ('active', 'paused', 'blocked') {filter}
                 ORDER BY a.id LIMIT ?2",
            ))?;
            let read = |row: &Row<'_>| read_event(row, 0);
            let iter = match session {
                Some(session) => query.query_map(params![key, limit, session], read)?,
                None => query.query_map(params![key, limit], read)?,
            };
            Ok(iter.collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }
}
