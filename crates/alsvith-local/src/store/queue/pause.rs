use crate::session::{RequestStatus, TurnReceipt};
use anyhow::{Context, Result, ensure};
use rusqlite::TransactionBehavior;
use uuid::Uuid;

use super::{observe_receipt, read_receipt};
use crate::store::{SessionOwner, Store};

impl Store {
    pub async fn set_request_paused(&self, request: Uuid, paused: bool) -> Result<TurnReceipt> {
        let store = self.clone();
        self.write(move |database| {
            let tx = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let receipt = read_receipt(&tx, request)?.context("unknown request")?;
            let receipt = observe_receipt(&store, &tx, receipt)?;
            ensure!(
                receipt.status == RequestStatus::Running && !receipt.cancel_requested,
                "only an active request can be paused or resumed"
            );
            let id = request.to_string();
            if paused {
                tx.execute(
                    "INSERT OR IGNORE INTO run_holds (request_id) VALUES (?1)",
                    [&id],
                )?;
            } else {
                tx.execute("DELETE FROM run_holds WHERE request_id = ?1", [&id])?;
            }
            let receipt =
                read_receipt(&tx, request)?.context("could not read the active request")?;
            tx.commit()?;
            Ok(receipt)
        })
        .await
    }
}

impl SessionOwner<'_> {
    pub(in crate::store) async fn hold_requested(&self) -> Result<bool> {
        let session = self.id.to_string();
        self.store
            .read(move |database| {
                Ok(database.query_row(
                    "SELECT EXISTS(SELECT 1 FROM turn_queue q
                     WHERE q.session_id = ?1 AND q.status = 'running' AND (
                        EXISTS(SELECT 1 FROM run_holds h WHERE h.request_id = q.request_id)
                        OR EXISTS(SELECT 1 FROM goals g WHERE g.id = q.session_id
                                   AND g.current_request = q.request_id AND (g.status = 'paused'
                                   OR EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)))
                     ))",
                    [&session],
                    |row| row.get(0),
                )?)
            })
            .await
    }
}
