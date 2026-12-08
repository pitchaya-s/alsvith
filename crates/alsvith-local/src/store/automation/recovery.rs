use anyhow::Result;
use rusqlite::{TransactionBehavior, params};
use uuid::Uuid;

use super::{CONVERSATION_SOURCE, SUBSCRIPTION_TARGET};
use crate::store::{
    Store,
    queue::{WORKER_TARGETS, repair_previous_owner},
};

impl Store {
    /// Repair a bounded page of receipts if an execution owner stopped after
    /// recording a terminal journal entry but before settling its request.
    pub(crate) async fn reconcile_automation_outcomes(
        &self,
        targets: String,
        after: i64,
    ) -> Result<i64> {
        let candidates = self.read(move |db| {
            let mut query = db.prepare(&format!(
                "{WORKER_TARGETS}
                 SELECT q.rowid, q.session_id, q.request_id
                 FROM turn_queue q JOIN sessions s ON s.id = q.session_id
                 JOIN worker_targets w ON w.scope = s.scope AND w.profile = q.profile
                 JOIN events last ON last.session_id = q.session_id AND last.seq = (
                     SELECT e.seq FROM events e WHERE e.session_id = q.session_id
                       AND e.seq >= q.first_sequence
                       AND json_extract(e.body, '$.event') NOT IN ('effect_acknowledged', 'workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')
                     ORDER BY e.seq DESC LIMIT 1
                 )
                 WHERE q.rowid > ?2 AND q.status = 'running' AND {CONVERSATION_SOURCE}
                   AND json_extract(last.body, '$.event') = 'run_finished'
                   AND EXISTS (
                       SELECT 1 FROM schedules job JOIN schedule_event_subscriptions b ON b.schedule_id = job.id
                       WHERE b.kind = 'turn_' || json_extract(last.body, '$.outcome') AND {SUBSCRIPTION_TARGET}
                   )
                 ORDER BY q.rowid LIMIT 16",
            ))?;
            let candidates = query.query_map(params![targets, after], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(candidates)
        }).await?;
        let cursor = candidates.last().map_or(0, |(row, _, _)| *row);
        for (_, session, request) in candidates {
            let Some(owner) = self.try_acquire_session(Uuid::parse_str(&session)?)? else {
                continue;
            };
            let lease = owner.lease.clone();
            let store = self.clone();
            self.write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let current = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turn_queue
                     WHERE request_id = ?1 AND session_id = ?2 AND status = 'running')",
                    params![request, session],
                    |row| row.get::<_, bool>(0),
                )?;
                if current {
                    repair_previous_owner(&store, &tx, &session)?;
                }
                tx.commit()?;
                Ok(())
            })
            .await?;
        }
        Ok(cursor)
    }
}
