use anyhow::Result;
use rusqlite::params;
use uuid::Uuid;

use crate::store::{Store, goals::claimable_request_sql};

pub(crate) struct BackgroundRequest {
    pub cursor: i64,
    pub session: Uuid,
    pub request: Uuid,
    pub worker: usize,
}

pub(in crate::store) const WORKER_TARGETS: &str = "
WITH worker_targets AS (
    SELECT key AS worker, json_extract(value, '$[0]') AS scope,
           json_extract(value, '$[1]') AS profile, json_extract(value, '$[2]') AS agent
    FROM json_each(?1)
)";

impl Store {
    pub(crate) async fn background_request_available(
        &self,
        session: Uuid,
        request: Uuid,
    ) -> Result<bool> {
        self.read(move |db| {
            let claimable = claimable_request_sql();
            Ok(db.query_row(
                &format!(
                    "SELECT EXISTS(
                    SELECT 1 FROM turn_queue q
                    WHERE q.request_id = ?1 AND q.session_id = ?2 AND q.status = 'queued'
                      AND {claimable}
                      AND NOT EXISTS (SELECT 1 FROM pending_effects p WHERE p.session_id = ?2)
                 )"
                ),
                params![request.to_string(), session.to_string()],
                |row| row.get(0),
            )?)
        })
        .await
    }

    pub(crate) async fn background_requests(
        &self,
        targets: String,
        after: i64,
    ) -> Result<Vec<BackgroundRequest>> {
        self.read(move |db| {
            let claimable = claimable_request_sql();
            let mut query = db.prepare(&format!(
                "{WORKER_TARGETS}
                 SELECT q.rowid, q.session_id, q.request_id, w.worker
                 FROM turn_queue q JOIN sessions s ON s.id = q.session_id
                 JOIN worker_targets w ON s.scope = w.scope AND q.profile = w.profile
                 WHERE q.rowid > ?2
                   AND q.status = 'queued'
                   AND json_extract(q.input, '$.scheduling') = 'background'
                   AND coalesce(json_extract(q.input, '$.agent'), w.agent) = w.agent
                   AND {claimable}
                   AND q.rowid = (SELECT min(head.rowid) FROM turn_queue head
                                  WHERE head.session_id = q.session_id AND head.status = 'queued')
                   AND NOT EXISTS (SELECT 1 FROM pending_effects p WHERE p.session_id = q.session_id)
                 ORDER BY q.rowid LIMIT 32",
            ))?;
            let rows = query.query_map(params![targets, after], |row| {
                Ok((row.get(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?, row.get::<_, u32>(3)?))
            })?;
            rows.map(|row| {
                let (cursor, session, request, worker) = row?;
                Ok(BackgroundRequest {
                    cursor,
                    session: Uuid::parse_str(&session)?,
                    request: Uuid::parse_str(&request)?,
                    worker: worker as usize,
                })
            }).collect()
        }).await
    }
}
