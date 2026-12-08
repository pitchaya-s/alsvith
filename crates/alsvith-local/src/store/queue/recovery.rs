mod delegations;
mod stages;

use crate::session::{QueuedTurn, RequestStatus};
use anyhow::{Context, Result, ensure};
use rusqlite::{TransactionBehavior, params};
use uuid::Uuid;

use super::{
    owned::{OwnedQueue, ensure_agent, last_sequence, repair_previous_owner},
    read_receipt,
};
use crate::store::{events::read_events_after, plans};

pub(crate) use stages::TurnCheckpoint;

pub(crate) struct InterruptedTurn {
    pub turn: QueuedTurn,
    pub checkpoint: Option<TurnCheckpoint>,
}

impl OwnedQueue<'_, '_> {
    pub(crate) async fn interrupted(&self, request: Uuid) -> Result<InterruptedTurn> {
        let lease = self.owner.lease.clone();
        let store = self.owner.store.clone();
        let read_store = store.clone();
        let session = self.owner.id;
        let profile = self.profile.to_owned();
        let agent = self.agent.to_owned();
        self.owner
            .store
            .write(move |db| {
                let _lease = lease;
                let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
                repair_previous_owner(&store, &tx, &session.to_string())?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        self.owner
            .store
            .read(move |db| {
                let key = session.to_string();
                let receipt = read_receipt(db, request)?.context("unknown request")?;
                ensure!(
                    receipt.session_id == session && receipt.status == RequestStatus::Interrupted,
                    "only an interrupted request in this session can be recovered"
                );
                ensure!(
                    !receipt.cancel_requested,
                    "the interrupted request had a cancellation request"
                );
                plans::ensure_retained(db, request)?;
                ensure!(
                    crate::store::goals::permits_claim(db, &request.to_string())?,
                    "resume the goal before recovering its request"
                );
                ensure!(
                    receipt.profile == profile,
                    "request {request} uses profile {:?}. Select that profile to recover it",
                    receipt.profile
                );
                let input: String = db.query_row(
                    "SELECT input FROM turn_queue WHERE request_id = ?1",
                    [request.to_string()],
                    |row| row.get(0),
                )?;
                let input: crate::session::TurnInput = serde_json::from_str(&input)?;
                ensure_agent(input.agent.as_deref(), &agent, request)?;
                let latest: Option<i64> = db.query_row(
                    "SELECT max(seq) FROM events WHERE session_id = ?1
                 AND json_extract(body, '$.event') NOT IN ('effect_acknowledged', 'workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')",
                    [&key],
                    |row| row.get(0),
                )?;
                let checkpoint = match receipt.first_sequence {
                    Some(first) => {
                        ensure!(
                            receipt.last_sequence == latest,
                            "the session journal advanced. Recover only the latest interrupted run"
                        );
                        Some(TurnCheckpoint::from_events(
                            &read_store,
                            db,
                            session,
                            request,
                            read_events_after(db, session, first - 1)?,
                            1 + input.subsequent.len(),
                        )?)
                    }
                    None => {
                        let overtaken: bool = db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM turn_queue
                         WHERE session_id = ?1 AND first_sequence IS NOT NULL
                           AND rowid > (SELECT rowid FROM turn_queue WHERE request_id = ?2))",
                            params![key, request.to_string()],
                            |row| row.get(0),
                        )?;
                        ensure!(!overtaken, "a newer request already ran in this session");
                        None
                    }
                };
                Ok(InterruptedTurn {
                    turn: QueuedTurn {
                        request_id: request,
                        input,
                    },
                    checkpoint,
                })
            })
            .await
    }

    /// The session lease excludes execution between inspecting and claiming this turn.
    pub(crate) async fn claim_interrupted(&self, request: Uuid) -> Result<()> {
        let lease = self.owner.lease.clone();
        let session = self.owner.id.to_string();
        self.owner.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            plans::ensure_retained(&tx, request)?;
            ensure!(
                crate::store::goals::permits_claim(&tx, &request.to_string())?,
                "resume the goal before recovering its request"
            );
            let next = last_sequence(&tx, &session)? + 1;
            let changed = tx.execute(
                "UPDATE turn_queue SET status = 'running', detail = NULL, last_sequence = NULL,
                 first_sequence = coalesce(first_sequence, ?3)
                 WHERE request_id = ?1 AND session_id = ?2 AND status = 'interrupted' AND NOT cancel_requested",
                params![request.to_string(), session, next],
            )?;
            ensure!(changed == 1, "the request is no longer available for recovery");
            tx.commit()?;
            Ok(())
        }).await
    }
}
