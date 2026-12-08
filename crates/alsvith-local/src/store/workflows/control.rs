use anyhow::{Result, ensure};
use rusqlite::{TransactionBehavior, params};
use uuid::Uuid;

use crate::store::{Store, goals};

use super::{WorkflowRun, WorkflowStatus, load, record};

#[derive(Clone, Copy)]
pub enum WorkflowControl {
    Pause,
    Resume,
    Cancel,
}

impl Store {
    pub async fn control_workflow(
        &self,
        id: Uuid,
        control: WorkflowControl,
    ) -> Result<WorkflowRun> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let run = load(&tx, id)?;
            if matches!(
                (run.info.status, control),
                (WorkflowStatus::Paused, WorkflowControl::Pause)
                    | (
                        WorkflowStatus::Active | WorkflowStatus::NeedsAttention,
                        WorkflowControl::Resume
                    )
                    | (WorkflowStatus::Cancelled, WorkflowControl::Cancel)
            ) {
                return Ok(run);
            }
            ensure!(
                !run.info.status.is_terminal(),
                "this workflow run is already terminal"
            );
            let (state, action) = match control {
                WorkflowControl::Pause => ("paused", "Paused by user"),
                WorkflowControl::Resume => ("active", "Resumed by user"),
                WorkflowControl::Cancel => {
                    let reason = "Cancelled with its workflow";
                    for mut goal in run
                        .tasks
                        .into_iter()
                        .filter_map(|task| task.goal)
                        .filter(|goal| !goal.status.is_terminal())
                    {
                        let request = goal.current_request;
                        goals::cancel(&tx, &mut goal, reason)?;
                        goals::save(&tx, &mut goal, request, reason)?;
                    }
                    ("cancelled", "Cancelled by user")
                }
            };
            tx.execute(
                "UPDATE workflow_runs SET state = ?2 WHERE id = ?1",
                params![id.to_string(), state],
            )?;
            record(&tx, id, action)?;
            let run = load(&tx, id)?;
            tx.commit()?;
            Ok(run)
        })
        .await
    }

    pub async fn forget_workflow(&self, id: Uuid) -> Result<()> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let run = load(&tx, id)?;
            ensure!(
                run.info.status.is_terminal()
                    && run
                        .tasks
                        .iter()
                        .filter_map(|task| task.goal.as_ref())
                        .all(|goal| goal.current_request.is_none()),
                "finish or cancel the workflow and settle its requests before forgetting it"
            );
            tx.execute("DELETE FROM workflow_runs WHERE id = ?1", [id.to_string()])?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
}
