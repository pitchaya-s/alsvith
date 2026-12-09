use std::time::Duration;

use alsvith_core::RunOutcome;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use uuid::Uuid;

use super::{RECEIPT_FIELDS, read_receipt, receipt_row};
use crate::{
    session::{QueuedTurn, RequestStatus, Scheduling, TurnInput, TurnReceipt},
    store::{SessionOwner, Store, automation},
};

pub(crate) struct OwnedQueue<'a, 'store> {
    pub owner: &'a SessionOwner<'store>,
    pub profile: &'a str,
    pub agent: &'a str,
    pub scheduling: Scheduling,
}

impl SessionOwner<'_> {
    pub(crate) async fn prepare_maintenance(&self) -> Result<()> {
        let lease = self.lease.clone();
        let store = self.store.clone();
        let session = self.id.to_string();
        self.store
            .write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                ensure!(
                    !crate::store::goals::is_goal_session(&tx, &session)?,
                    "goal turns manage compaction under their own budgets"
                );
                repair_previous_owner(&store, &tx, &session)?;
                let queued: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turn_queue WHERE session_id = ?1 AND status = 'queued')",
                    [&session],
                    |row| row.get(0),
                )?;
                ensure!(!queued, "settle queued requests before compacting");
                tx.commit()?;
                Ok(())
            })
            .await
    }
}

impl OwnedQueue<'_, '_> {
    pub(crate) async fn wait_for_cancellation(&self, request: Uuid) {
        loop {
            let requested = self
                .owner
                .store
                .read(move |db| {
                    Ok(db.query_row(
                        "SELECT cancel_requested FROM turn_queue WHERE request_id = ?1",
                        [request.to_string()],
                        |row| row.get::<_, bool>(0),
                    )?)
                })
                .await;
            // The execution owner needs a readable journal to honor durable
            // cancellation requests. Stop safely if it loses that connection.
            if requested.unwrap_or(true) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Claims the FIFO head if it matches the optional request ID.
    pub(crate) async fn claim(&self, expected: Option<Uuid>) -> Result<Option<QueuedTurn>> {
        let lease = self.owner.lease.clone();
        let store = self.owner.store.clone();
        let session = self.owner.id.to_string();
        let profile = self.profile.to_owned();
        let agent = self.agent.to_owned();
        let scheduling = self.scheduling;
        self.owner.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let last = last_sequence(&tx, &session)?;
            repair_previous_owner(&store, &tx, &session)?;
            let head: Option<(String, String, String)> = tx.query_row(
                "SELECT request_id, profile, input FROM turn_queue
                 WHERE session_id = ?1 AND status = 'queued' ORDER BY rowid LIMIT 1",
                [&session], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            ).optional()?;
            let Some((id, saved_profile, payload)) = head else {
                tx.commit()?;
                return Ok(None);
            };
            let request_id = Uuid::parse_str(&id)?;
            if expected.is_some_and(|id| id != request_id) {
                tx.commit()?;
                return Ok(None);
            }
            let input: TurnInput = serde_json::from_str(&payload).context("read queued input")?;
            if input.scheduling != scheduling {
                tx.commit()?;
                return Ok(None);
            }
            ensure!(saved_profile == profile, "queued request {request_id} uses profile {saved_profile:?}. Select that profile to continue");
            ensure_agent(input.agent.as_deref(), &agent, request_id)?;
            if !crate::store::goals::permits_claim(&tx, &id)? {
                tx.commit()?;
                return Ok(None);
            }
            tx.execute(
                "UPDATE turn_queue SET status = 'running', first_sequence = ?2 WHERE request_id = ?1",
                params![id, last + 1],
            )?;
            tx.commit()?;
            Ok(Some(QueuedTurn { request_id, input }))
        }).await
    }

    pub(crate) async fn settle(&self, request: Uuid, outcome: &RunOutcome) -> Result<TurnReceipt> {
        let lease = self.owner.lease.clone();
        let session = self.owner.id.to_string();
        let status = RequestStatus::from(outcome);
        let detail = outcome.detail().map(str::to_owned);
        let store = self.owner.store.clone();
        self.owner
            .store
            .write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let last = last_sequence(&tx, &session)?;
                let changed = tx.execute(
                    "UPDATE turn_queue SET status = ?3, detail = ?4,
                    last_sequence = CASE WHEN first_sequence <= ?5 THEN ?5 END,
                    first_sequence = CASE WHEN first_sequence <= ?5 THEN first_sequence END
                 WHERE session_id = ?1 AND request_id = ?2 AND status = 'running'",
                    params![session, request.to_string(), status.as_str(), detail, last],
                )?;
                ensure!(
                    changed == 1,
                    "request {request} is no longer running in this session"
                );
                tx.execute(
                    "DELETE FROM waiting_reviews WHERE request_id = ?1",
                    [request.to_string()],
                )?;
                store.discard_question_registrations(&tx, request)?;
                tx.execute(
                    "DELETE FROM run_holds WHERE request_id = ?1",
                    [request.to_string()],
                )?;
                let receipt = read_receipt(&tx, request)?.context("read settled request")?;
                automation::record_turn_outcome(&tx, &receipt)?;
                tx.commit()?;
                Ok(receipt)
            })
            .await
    }
}

pub(super) fn ensure_agent(saved: Option<&str>, selected: &str, request: Uuid) -> Result<()> {
    if let Some(saved) = saved {
        ensure!(
            saved == selected,
            "request {request} uses agent {saved:?}. Select that agent to continue"
        );
    }
    Ok(())
}

pub(super) fn last_sequence(db: &Connection, session: &str) -> Result<i64> {
    Ok(db.query_row(
        "SELECT coalesce(max(seq), 0) FROM events WHERE session_id = ?1",
        [session],
        |row| row.get(0),
    )?)
}

pub(in crate::store) fn repair_previous_owner(
    store: &Store,
    db: &Connection,
    session: &str,
) -> Result<()> {
    let receipt = db.query_row(
        &format!("SELECT {RECEIPT_FIELDS} FROM turn_queue WHERE session_id = ?1 AND status = 'running'"),
        [session],
        receipt_row,
    ).optional()?;
    if let Some(mut receipt) = receipt {
        recover_receipt(db, &mut receipt)?;
        db.execute(
            "UPDATE turn_queue SET status = ?2, detail = ?3, first_sequence = ?4, last_sequence = ?5
             WHERE request_id = ?1",
            params![receipt.request_id.to_string(), receipt.status.as_str(), receipt.detail,
                receipt.first_sequence, receipt.last_sequence],
        )?;
        store.discard_review_registrations(db, receipt.request_id)?;
        store.discard_question_registrations(db, receipt.request_id)?;
        db.execute(
            "DELETE FROM run_holds WHERE request_id = ?1",
            [receipt.request_id.to_string()],
        )?;
        automation::record_turn_outcome(db, &receipt)?;
    }
    Ok(())
}

pub(super) fn recover_receipt(db: &Connection, receipt: &mut TurnReceipt) -> Result<()> {
    receipt.status = RequestStatus::Interrupted;
    receipt.pause_requested = false;
    receipt.detail = Some("the execution owner exited before recording an outcome".into());
    let Some(first) = receipt.first_sequence else {
        return Ok(());
    };
    let session = receipt.session_id.to_string();
    let request = receipt.request_id.to_string();
    let last: Option<i64> = db.query_row(
        "SELECT max(seq) FROM events WHERE session_id = ?1 AND seq >= ?2
         AND json_extract(body, '$.event') NOT IN ('effect_acknowledged', 'workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')",
        params![session, first],
        |row| row.get(0),
    )?;
    let Some(last) = last else {
        receipt.first_sequence = None;
        return Ok(());
    };
    receipt.last_sequence = Some(last);
    // The lease excludes other runs in this interval. A stopped workflow cannot be
    // reconstructed from a successful intermediate step.
    let terminal: Option<(String, Option<String>)> = db
        .query_row(
            "SELECT json_extract(finish.body, '$.outcome'), json_extract(finish.body, '$.detail')
         FROM events finish JOIN events start ON start.session_id = finish.session_id
         WHERE finish.session_id = ?1 AND finish.seq = ?2 AND start.seq = ?3
           AND json_extract(start.body, '$.event') = 'run_started'
           AND json_extract(start.body, '$.run_id') = ?4
           AND json_extract(finish.body, '$.event') = 'run_finished'",
            params![session, last, first, request],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((status, detail)) = terminal else {
        return Ok(());
    };
    let expected: u32 = db.query_row(
        "SELECT 1 + coalesce(json_array_length(input, '$.subsequent'), 0)
         FROM turn_queue WHERE request_id = ?1",
        [&request],
        |row| row.get(0),
    )?;
    let finished: u32 = db.query_row(
        "SELECT count(*) FROM events WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3
         AND json_extract(body, '$.event') = 'run_finished'",
        params![session, first, last],
        |row| row.get(0),
    )?;
    let status = serde_json::from_value::<RequestStatus>(Value::String(status))?;
    match status {
        RequestStatus::Completed if expected == finished => {}
        RequestStatus::Blocked
        | RequestStatus::Cancelled
        | RequestStatus::Failed
        | RequestStatus::NeedsReconciliation => {}
        _ => return Ok(()),
    }
    receipt.status = status;
    receipt.detail = detail;
    Ok(())
}

#[cfg(test)]
mod tests {
    use alsvith_core::{Event, EventBody, Journal};

    use crate::{
        session::TurnInput,
        store::{Store, queue::Admission},
    };

    use super::*;

    #[tokio::test]
    async fn recovered_receipt_distinguishes_completed_turns_from_partial_workflows() -> Result<()>
    {
        let folder = tempfile::tempdir()?;
        let store = Store::open(&folder.path().join("data"))?;
        for (steps, expected) in [
            (0, RequestStatus::Completed),
            (1, RequestStatus::Interrupted),
        ] {
            let request = Uuid::new_v4();
            store
                .admit_turn(Admission {
                    request,
                    session: request,
                    resume: false,
                    preset: crate::store::SessionPreset {
                        profile: "fixture".into(),
                        agent: None,
                        policy: None,
                        effort: None,
                        disabled_tools: Default::default(),
                        skill_overrides: Default::default(),
                        mcp: Default::default(),
                        target: None,
                    },
                    preset_check: super::super::PresetCheck::Unchecked,
                    scope: "fixture".into(),
                    model: "fixture".into(),
                    workspace: None,
                    input: TurnInput {
                        prompt: "Write the first page".into(),
                        subsequent: vec!["Write the next page".into(); steps],
                        ..TurnInput::default()
                    },
                    limit: 32,
                })
                .await?;
            let owner = store.acquire_session(request)?;
            let queue = OwnedQueue {
                owner: &owner,
                profile: "fixture",
                agent: "general",
                scheduling: Scheduling::OnDemand,
            };
            assert!(queue.claim(Some(request)).await?.is_some());
            let event = |body| Event {
                session_id: request,
                run_id: request,
                sequence: None,
                body,
            };
            owner
                .append_run_start(
                    &event(EventBody::RunStarted {
                        model: "fixture".into(),
                        planning: false,
                        recovery: None,
                    }),
                    &event(EventBody::UserMessage {
                        text: "Write the first page".into(),
                        images: Vec::new(),
                    }),
                )
                .await?;
            owner
                .append(&event(EventBody::RunFinished {
                    outcome: "completed".into(),
                    detail: None,
                    structured_output: None,
                }))
                .await?;
            assert_eq!(store.request(request).await?.status, RequestStatus::Running);
            drop(owner);
            let recovered = store.request(request).await?;
            assert_eq!(recovered.status, expected);
            assert_eq!(
                (recovered.first_sequence, recovered.last_sequence),
                (Some(1), Some(3))
            );
        }
        Ok(())
    }
}
