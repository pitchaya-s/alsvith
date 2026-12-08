use alsvith_core::{Goal, GoalRevision, GoalStatus};
use anyhow::{Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    GoalEnvironment,
    advance::pending_effect,
    dependencies, load, save,
    verification::{ensure_can_complete, requires_verified_acceptance},
    verify_note,
};
use crate::store::{Store, workflows::branches};

pub enum GoalControl {
    Pause,
    Resume { max_turns: Option<u32> },
    Cancel,
    Complete(String),
}

impl Store {
    pub async fn control_goal(&self, id: Uuid, control: GoalControl) -> Result<Goal> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut goal = load(&tx, id)?.view;
            let request = goal.current_request;
            let detail = match control {
                GoalControl::Pause => {
                    ensure!(goal.status == GoalStatus::Active, "only an active goal can be paused");
                    goal.status = GoalStatus::Paused;
                    "Paused by user".into()
                }
                GoalControl::Resume { max_turns } => {
                    if goal.workflow.is_some() {
                        branches::ensure_can_resume(&tx, id)?;
                    }
                    ensure!(
                        matches!(goal.status, GoalStatus::Paused | GoalStatus::Blocked)
                            || (goal.status == GoalStatus::Exhausted && max_turns.is_some()),
                        "resume a paused or blocked goal or raise the turn limit of an exhausted goal"
                    );
                    if let Some(limit) = max_turns {
                        ensure!(
                            limit > goal.spec.max_turns && limit >= goal.turns,
                            "the new turn limit must raise the current allowance"
                        );
                        goal.spec.max_turns = limit;
                        goal.spec.validate()?;
                        tx.execute(
                            "UPDATE goals SET spec = ?2 WHERE id = ?1",
                            rusqlite::params![id.to_string(), serde_json::to_string(&goal.spec)?],
                        )?;
                    }
                    goal.status = GoalStatus::Active;
                    max_turns.map_or("Resumed by user".into(), |limit| format!("Resumed with a limit of {limit} turns"))
                }
                GoalControl::Cancel => {
                    cancel(&tx, &mut goal, "Goal cancelled by user")?;
                    "Cancelled by user".into()
                }
                GoalControl::Complete(evidence) => {
                    verify_note(&evidence)?;
                    ensure_can_complete(&tx, &goal)?;
                    ensure!(
                        !requires_verified_acceptance(&tx, &goal)?,
                        "verify the goal's report checks and declared outputs before accepting it"
                    );
                    goal.status = GoalStatus::Completed;
                    format!("Accepted by user\n{evidence}")
                }
            };
            save(&tx, &mut goal, request, &detail)?;
            tx.commit()?;
            Ok(goal)
        }).await
    }

    pub async fn revise_goal(&self, id: Uuid, revision: GoalRevision) -> Result<Goal> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut goal = load(&tx, id)?.view;
            ensure_revision_boundary(&goal, &revision)?;
            let mut revised = Vec::new();
            if let Some(objective) = revision.objective {
                goal.spec.objective = objective;
                revised.push("objective");
            }
            if let Some(acceptance) = revision.acceptance {
                goal.spec.acceptance = acceptance;
                revised.push("acceptance criteria");
            }
            if let Some(priority) = revision.priority {
                goal.spec.priority = priority;
                revised.push("priority");
            }
            if let Some(prerequisites) = revision.after {
                dependencies::replace(&tx, id, &prerequisites)?;
                revised.push("prerequisites");
            }
            ensure!(!revised.is_empty(), "specify at least one goal revision");
            goal.spec.validate()?;
            tx.execute(
                "UPDATE goals SET spec = ?2, priority = ?3 WHERE id = ?1",
                params![
                    id.to_string(),
                    serde_json::to_string(&goal.spec)?,
                    goal.spec.priority
                ],
            )?;
            save(
                &tx,
                &mut goal,
                None,
                &format!("Revised {}", revised.join(", ")),
            )?;
            let goal = load(&tx, id)?.view;
            tx.commit()?;
            Ok(goal)
        })
        .await
    }

    pub(crate) async fn assign_goal(&self, id: Uuid, environment: GoalEnvironment) -> Result<Goal> {
        let lease = self.lock(id)?;
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let saved = load(&tx, id)?;
            let mut goal = saved.view;
            ensure!(
                matches!(goal.status, GoalStatus::Paused | GoalStatus::Blocked)
                    && goal.current_request.is_none(),
                "assign a paused or blocked goal between settled turns"
            );
            let key = id.to_string();
            ensure!(
                pending_effect(&tx, &key)?.is_none(),
                "acknowledge uncertain effects before assigning this goal"
            );
            ensure!(
                goal.workspace == environment.workspace,
                "select this goal's original workspace to assign it"
            );
            if saved.scope != environment.scope {
                ensure!(
                    saved
                        .scope
                        .rsplit_once(":workspace=")
                        .zip(environment.scope.rsplit_once(":workspace="))
                        .is_some_and(|((_, current), (_, replacement))| current == replacement),
                    "select the original workspace directory to assign this goal"
                );
                ensure!(
                    goal.turns == 0 && !has_session_data(&tx, &key)?,
                    "this goal already has work in its original model or workspace scope"
                );
            }
            tx.execute(
                "UPDATE sessions SET scope = ?2, model = ?3 WHERE id = ?1",
                params![key, environment.scope, environment.model],
            )?;
            tx.execute(
                "UPDATE goals SET profile = ?2, authority = ?3, effort = ?4 WHERE id = ?1",
                params![
                    key,
                    environment.profile,
                    serde_json::to_string(&environment.authority)?,
                    serde_json::to_string(&environment.effort)?
                ],
            )?;
            if let Some(preset) = &environment.preset {
                super::presets::write(&tx, &key, preset)?;
            }
            let detail = format!(
                "Assigned from {} to {} ({})",
                goal.profile, environment.profile, environment.model
            );
            goal.status = GoalStatus::Paused;
            save(&tx, &mut goal, None, &detail)?;
            let goal = load(&tx, id)?.view;
            tx.commit()?;
            Ok(goal)
        })
        .await
    }
}

pub(in crate::store) fn cancel(db: &Connection, goal: &mut Goal, reason: &str) -> Result<()> {
    ensure!(!goal.status.is_terminal(), "this goal is already terminal");
    if let Some(request) = goal.current_request {
        let key = request.to_string();
        db.execute(
            "UPDATE turn_queue SET status = 'cancelled', detail = ?2
             WHERE request_id = ?1 AND status IN ('queued', 'interrupted')",
            params![key, reason],
        )?;
        db.execute(
            "UPDATE turn_queue SET cancel_requested = 1 WHERE request_id = ?1 AND status = 'running'",
            [&key],
        )?;
    }
    goal.status = GoalStatus::Cancelled;
    Ok(())
}

fn ensure_revision_boundary(goal: &Goal, revision: &GoalRevision) -> Result<()> {
    ensure!(
        goal.current_request.is_none() && goal.status != GoalStatus::AwaitingVerification,
        "revise the goal between settled turns, before a verification is pending"
    );
    if goal.status.is_terminal() {
        ensure!(
            revision.objective.is_none()
                && revision.acceptance.is_none()
                && revision.priority.is_none()
                && revision.after.as_ref().is_some_and(|after| {
                    after
                        .iter()
                        .all(|id| goal.prerequisites.iter().any(|p| p.id == *id))
                }),
            "terminal goals allow only removal of prerequisite links"
        );
    }
    Ok(())
}

fn has_session_data(db: &Connection, session: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1)
             OR EXISTS (SELECT 1 FROM turn_queue WHERE session_id = ?1)",
        [session],
        |row| row.get(0),
    )?)
}
