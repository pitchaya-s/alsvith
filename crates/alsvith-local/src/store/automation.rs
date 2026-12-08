mod recovery;

use crate::session::TurnReceipt;
use anyhow::Result;
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::automation::EventKind;

use super::{Store, goals, queue::WORKER_TARGETS};

const CONVERSATION_SOURCE: &str = "
    json_extract(q.input, '$.delegation.parent_session') IS NULL
    AND NOT EXISTS (SELECT 1 FROM goals g WHERE g.id = s.id)";

const SUBSCRIPTION_TARGET: &str = "
    job.scope = s.scope AND job.profile = q.profile
    AND job.state IN ('active', 'paused', 'blocked')
    AND (b.session_filter IS NULL OR b.session_filter = s.id)";

pub(super) fn record_session_event(
    db: &Connection,
    kind: EventKind,
    session: Uuid,
    request: Uuid,
    sequence: Option<i64>,
) -> Result<()> {
    db.execute(
        &format!(
            "INSERT INTO automation_events
             (kind, source_key, scope, profile, recorded_ms, session_id, request_id, journal_sequence)
         SELECT ?1, ?3, s.scope, q.profile, ?5, s.id, q.request_id, ?4
         FROM sessions s JOIN turn_queue q ON q.session_id = s.id AND q.request_id = ?3
         WHERE s.id = ?2 AND {CONVERSATION_SOURCE}
           AND EXISTS (
               SELECT 1 FROM schedules job JOIN schedule_event_subscriptions b ON b.schedule_id = job.id
               WHERE b.kind = ?1 AND {SUBSCRIPTION_TARGET}
           )
         ON CONFLICT (kind, source_key, scope, profile) DO NOTHING",
        ),
        params![
            kind.as_str(),
            session.to_string(),
            request.to_string(),
            sequence,
            goals::now_ms()?
        ],
    )?;
    Ok(())
}

pub(in crate::store) fn record_turn_outcome(db: &Connection, receipt: &TurnReceipt) -> Result<()> {
    if let Some(kind) = EventKind::for_outcome(receipt.status) {
        record_session_event(
            db,
            kind,
            receipt.session_id,
            receipt.request_id,
            receipt.last_sequence,
        )?;
    }
    Ok(())
}

impl Store {
    pub(crate) async fn record_supervisor_start(
        &self,
        targets: String,
        supervisor: Uuid,
    ) -> Result<()> {
        self.write(move |db| {
            db.execute(
                &format!(
                    "{WORKER_TARGETS}
                     INSERT INTO automation_events (kind, source_key, scope, profile, recorded_ms, supervisor_id)
                     SELECT ?2, ?3, w.scope, w.profile, ?4, ?3 FROM worker_targets w
                     WHERE EXISTS (
                         SELECT 1 FROM schedules job
                         JOIN schedule_event_subscriptions b ON b.schedule_id = job.id
                         WHERE job.scope = w.scope AND job.profile = w.profile
                           AND job.state IN ('active', 'paused', 'blocked')
                           AND b.kind = ?2 AND b.session_filter IS NULL
                     )
                     ON CONFLICT (kind, source_key, scope, profile) DO NOTHING"
                ),
                params![
                    targets,
                    EventKind::SupervisorStarted.as_str(),
                    supervisor.to_string(),
                    goals::now_ms()?
                ],
            )?;
            Ok(())
        })
        .await
    }
}
