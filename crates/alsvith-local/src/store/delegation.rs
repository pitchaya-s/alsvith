use crate::session::{RequestStatus, TurnReceipt};
use alsvith_core::{Event, EventBody};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use uuid::Uuid;

use super::{
    Store,
    queue::{observe_receipt, read_receipt},
    session_exists, use_connection,
};

#[derive(Serialize)]
pub struct ChildSession {
    pub session_id: Uuid,
    pub parent_session: Uuid,
    pub parent_profile: String,
    pub profile: String,
    pub initial_request: Uuid,
    pub status: RequestStatus,
}

#[derive(Serialize)]
pub struct ChildResult {
    pub session_id: Uuid,
    pub request_id: Uuid,
    pub sequence: i64,
    pub text: String,
}

impl Store {
    pub async fn child_sessions(&self, parent: Uuid) -> Result<Vec<ChildSession>> {
        let store = self.clone();
        use_connection(&self.reader, move |db| {
            ensure!(session_exists(db, parent)?, "parent session {parent} does not exist");
            let mut query = db.prepare(
                "SELECT q.session_id, q.request_id, q.profile,
                        json_extract(q.input, '$.delegation.parent_profile')
                 FROM turn_queue q
                 WHERE json_extract(q.input, '$.delegation.parent_session') = ?1
                   AND q.rowid = (
                       SELECT min(initial.rowid) FROM turn_queue initial WHERE initial.session_id = q.session_id
                   )
                 ORDER BY q.rowid DESC LIMIT 200",
            )?;
            let rows = query.query_map([parent.to_string()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get(2)?, row.get(3)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            drop(query);
            rows.into_iter().map(|(session, request, profile, parent_profile)| {
                let request = Uuid::parse_str(&request)?;
                let receipt = read_receipt(db, request)?.context("child request no longer exists")?;
                Ok(ChildSession {
                    session_id: Uuid::parse_str(&session)?,
                    parent_session: parent,
                    parent_profile,
                    profile,
                    initial_request: request,
                    status: observe_receipt(&store, db, receipt)?.status,
                })
            }).collect()
        }).await
    }

    pub async fn child_result(&self, parent: Uuid, session: Uuid) -> Result<ChildResult> {
        let request = self
            .read(move |db| {
                let request: String = db
                    .query_row(
                        "SELECT request_id FROM turn_queue WHERE session_id = ?1
                     AND rowid = (SELECT min(rowid) FROM turn_queue WHERE session_id = ?1)
                     AND json_extract(input, '$.delegation.parent_session') = ?2",
                        params![session.to_string(), parent.to_string()],
                        |row| row.get(0),
                    )
                    .optional()?
                    .with_context(|| format!("session {session} is not a child of {parent}"))?;
                Ok(Uuid::parse_str(&request)?)
            })
            .await?;
        let receipt = self.request(request).await?;
        self.completed_child_response(receipt).await
    }

    pub(crate) async fn completed_child_response(
        &self,
        receipt: TurnReceipt,
    ) -> Result<ChildResult> {
        self.read(move |db| read_completed_child_response(db, &receipt))
            .await
    }
}

pub(super) fn read_completed_child_response(
    db: &Connection,
    receipt: &TurnReceipt,
) -> Result<ChildResult> {
    let session_id = receipt.session_id;
    let request_id = receipt.request_id;
    ensure!(
        receipt.status == RequestStatus::Completed,
        "child request {request_id} is {}",
        receipt.status.as_str()
    );
    let (Some(first), Some(last)) = (receipt.first_sequence, receipt.last_sequence) else {
        bail!("completed child request {request_id} has no journal range");
    };
    let (sequence, body): (i64, String) = db
        .query_row(
            "SELECT seq, body FROM events WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3
             AND json_extract(body, '$.run_id') = ?4
             AND json_extract(body, '$.event') = 'model_finished' ORDER BY seq DESC LIMIT 1",
            params![session_id.to_string(), first, last, request_id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
        .with_context(|| format!("child request {request_id} has no committed answer"))?;
    let event: Event = serde_json::from_str(&body)?;
    let EventBody::ModelFinished { response, .. } = event.body else {
        bail!("invalid model completion in child request {request_id}");
    };
    ensure!(
        response.calls.is_empty(),
        "child request {request_id} ended with pending tool calls"
    );
    Ok(ChildResult {
        session_id,
        request_id,
        sequence,
        text: response.text,
    })
}
