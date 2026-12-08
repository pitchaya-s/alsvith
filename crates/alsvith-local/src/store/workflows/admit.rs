use std::collections::BTreeMap;

use alsvith_core::GoalSchedule;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    config::WorkflowPlan,
    store::{Store, goals},
};

use super::{WorkflowRun, artifacts, branches, load, record};

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct PreparedWorkflow {
    pub plan: WorkflowPlan,
    pub primary: String,
    pub workspace: Option<String>,
    pub environments: BTreeMap<String, goals::GoalEnvironment>,
}

impl Store {
    pub(crate) async fn admit_workflow(
        &self,
        id: Uuid,
        prepared: PreparedWorkflow,
        paused: bool,
    ) -> Result<WorkflowRun> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            prepared.admit(&tx, id, paused)?;
            let view = load(&tx, id)?;
            tx.commit()?;
            Ok(view)
        })
        .await
    }
}

impl PreparedWorkflow {
    pub(in crate::store) fn admit(&self, db: &Connection, id: Uuid, paused: bool) -> Result<()> {
        self.plan.validate_limits()?;
        let key = id.to_string();
        let fingerprint = self.fingerprint(paused)?;
        let prior: Option<String> = db
            .query_row(
                "SELECT fingerprint FROM workflow_runs WHERE id = ?1",
                [&key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(prior) = prior {
            ensure!(
                prior == fingerprint,
                "workflow run ID already belongs to different inputs, tasks or workers"
            );
            return Ok(());
        }
        self.insert(db, id, &key, &fingerprint, paused)
    }

    fn fingerprint(&self, paused: bool) -> Result<String> {
        let workers: Vec<_> = self
            .environments
            .iter()
            .map(|(name, env)| (name, &env.scope, env.authority.fingerprint(), env.effort))
            .collect();
        let mut value =
            serde_json::to_value((&self.plan, &self.primary, &self.workspace, workers, paused))?;
        value.sort_all_objects();
        let mut hash = Sha256::new();
        serde_json::to_writer(&mut hash, &value)?;
        Ok(format!("{:x}", hash.finalize()))
    }

    fn insert(
        &self,
        db: &Connection,
        id: Uuid,
        key: &str,
        fingerprint: &str,
        paused: bool,
    ) -> Result<()> {
        let now = goals::now_ms()?;
        let workflow_deadline = goals::deadline(now, self.plan.limits.max_seconds)?;
        let state = if paused { "paused" } else { "active" };
        db.execute(
            "INSERT INTO workflow_runs (id, name, workspace, inputs, limits, fingerprint, state, deadline_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![key, self.plan.name, self.workspace,
                serde_json::to_string(&self.plan.inputs)?, serde_json::to_string(&self.plan.limits)?,
                fingerprint, state, workflow_deadline],
        )?;
        let mut ids = BTreeMap::new();
        for (ordinal, task) in self.plan.tasks.iter().enumerate() {
            let goal_id = if task.skip.is_some() {
                None
            } else {
                let after = task
                    .after
                    .iter()
                    .map(|parent| {
                        ids.get(parent.as_str())
                            .copied()
                            .with_context(|| format!("missing admitted prerequisite {parent:?}"))
                    })
                    .collect::<Result<Vec<_>>>()?;
                let env = self
                    .environments
                    .get(task.profile.as_deref().unwrap_or(&self.primary))
                    .with_context(|| format!("missing worker for task {:?}", task.key))?;
                let deadline = goals::deadline(now, task.goal.max_seconds)?
                    .into_iter()
                    .chain(workflow_deadline)
                    .min();
                let goal = Uuid::new_v4();
                goals::insert(
                    db,
                    goal,
                    &task.goal,
                    GoalSchedule {
                        after,
                        paused: false,
                    },
                    env,
                    deadline,
                )?;
                ids.insert(task.key.as_str(), goal);
                Some(goal)
            };
            db.execute(
                "INSERT INTO workflow_tasks (run_id, key, ordinal, goal_id, planned_after, skipped)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    key,
                    task.key,
                    ordinal as u32,
                    goal_id.map(|id| id.to_string()),
                    serde_json::to_string(&task.after)?,
                    task.skip
                ],
            )?;
            artifacts::declare(db, key, task)?;
            if task.skip.is_none()
                && let Some(condition) = &task.when
            {
                branches::declare(db, key, &task.key, condition)?;
            }
        }
        record(db, id, if paused { "Started paused" } else { "Started" })
    }
}
