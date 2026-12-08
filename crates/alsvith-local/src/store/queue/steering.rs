use alsvith_core::{Event, EventBody};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::store::{SessionOwner, journal::record_event};

const PENDING: &str = "
    FROM turn_queue
    WHERE session_id = ?1 AND status = 'queued' AND json_extract(input, '$.steer_run') = ?2
      AND profile = (SELECT profile FROM turn_queue WHERE session_id = ?1
                     AND status = 'running' AND cancel_requested = 0)";

pub(super) fn verify_target(
    db: &Connection,
    session: &str,
    run: Uuid,
    profile: &str,
    agent: Option<&str>,
) -> Result<()> {
    let boundary: Option<String> = db
        .query_row(
            "SELECT json_extract(body, '$.event') FROM events
         WHERE session_id = ?1 AND json_extract(body, '$.run_id') = ?2
         AND json_extract(body, '$.event') IN ('run_started', 'run_finished')
         ORDER BY seq DESC LIMIT 1",
            params![session, run.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    ensure!(
        boundary.is_some(),
        "steering target {run} is not a run in this session"
    );
    if boundary.as_deref() == Some("run_started") {
        let running: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT profile, json_extract(input, '$.agent') FROM turn_queue
                 WHERE session_id = ?1 AND status = 'running'",
                [session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((active, active_agent)) = running {
            ensure!(
                active == profile,
                "steering requires the active profile {active:?}"
            );
            if let Some(active_agent) = active_agent {
                ensure!(
                    agent == Some(active_agent.as_str()),
                    "steering requires the active agent {active_agent:?}"
                );
            }
        }
    }
    Ok(())
}

pub(super) fn verify_goal_target(db: &Connection, session: &str, run: Uuid) -> Result<()> {
    let active: bool = db.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM goals g JOIN turn_queue q ON q.request_id = g.current_request
             WHERE g.id = ?1 AND q.request_id = ?2 AND q.status = 'running'
               AND q.cancel_requested = 0 AND g.status IN ('active', 'paused')
               AND NOT EXISTS (
                   SELECT 1 FROM events e WHERE e.session_id = ?1
                     AND json_extract(e.body, '$.run_id') = ?2
                     AND json_extract(e.body, '$.event') = 'run_finished'
               )
         )",
        params![session, run.to_string()],
        |row| row.get(0),
    )?;
    ensure!(active, "steer a goal while its current turn is running");
    Ok(())
}

impl SessionOwner<'_> {
    pub(in crate::store) async fn has_steering(&self, run: Uuid) -> Result<bool> {
        let session = self.id.to_string();
        self.store
            .read(move |db| {
                Ok(db.query_row(
                    &format!("SELECT EXISTS(SELECT 1 {PENDING})"),
                    params![session, run.to_string()],
                    |row| row.get(0),
                )?)
            })
            .await
    }

    pub(in crate::store) async fn apply_steering(&self, run: Uuid) -> Result<Vec<Event>> {
        let lease = self.lease.clone();
        let session = self.id;
        self.store
            .write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let events = record_pending(&tx, session, run)?;
                tx.commit()?;
                Ok(events)
            })
            .await
    }
}

pub(in crate::store) fn record_pending(
    tx: &Transaction<'_>,
    session: Uuid,
    run: Uuid,
) -> Result<Vec<Event>> {
    let pending = {
        let mut query = tx.prepare(&format!(
            "SELECT request_id, json_extract(input, '$.prompt') {PENDING} ORDER BY rowid"
        ))?;
        query
            .query_map(params![session.to_string(), run.to_string()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut events = Vec::with_capacity(pending.len());
    for (id, text) in pending {
        let mut event = Event {
            session_id: session,
            run_id: run,
            sequence: None,
            body: EventBody::UserSteering {
                request_id: Uuid::parse_str(&id)?,
                text,
                check: None,
            },
        };
        let sequence = record_event(tx, event.clone())?;
        event.sequence = Some(sequence);
        tx.execute(
            "UPDATE turn_queue SET status = 'completed',
             first_sequence = ?2, last_sequence = ?2, detail = ?3
             WHERE request_id = ?1",
            params![id, sequence, format!("Steering applied to run {run}")],
        )?;
        events.push(event);
    }
    Ok(events)
}
