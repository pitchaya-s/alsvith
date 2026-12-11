use alsvith_core::{Goal, GoalDecision, GoalSpec, GoalStatus};
use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    GoalEnvironment, SavedGoal, dependencies, load_optional, now_ms, remaining,
    report::read_report, save, spending::request_spend,
};
use crate::session::{RequestStatus, Scheduling, TurnInput, TurnReceipt};
use crate::store::{
    Store,
    queue::{WORKER_TARGETS, queued_count, read_receipt, repair_previous_owner},
    schedules::workflow_event_source,
    workflows::{artifacts, branches},
};

pub(crate) struct GoalCandidate {
    pub worker: usize,
    pub session: Uuid,
}

pub(crate) enum GoalWork {
    Idle,
    Recover(Uuid),
    Verify,
}

impl Store {
    pub(crate) async fn goal_candidates(&self, targets: String) -> Result<Vec<GoalCandidate>> {
        self.read(move |db| {
            let unfinished = dependencies::UNFINISHED;
            let mut query = db.prepare(&format!(
                "{WORKER_TARGETS}
                 SELECT w.worker, g.id FROM goals g JOIN sessions s ON s.id = g.id
                 JOIN worker_targets w ON s.scope = w.scope AND g.profile = w.profile
                 WHERE ((
                    (g.status = 'active' AND (
                        g.current_request IS NOT NULL OR g.deadline_ms <= ?2 OR NOT EXISTS {unfinished}
                    ))
                    OR (g.status = 'awaiting_verification' AND {automatic_checks}))
                    AND NOT EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)
                    OR (g.status = 'cancelled' AND g.current_request IS NOT NULL)
                 ) AND NOT EXISTS (SELECT 1 FROM workspace_rewind_conversations r WHERE r.session_id = g.id)
                 ORDER BY g.priority DESC, g.rowid",
                automatic_checks = super::HAS_AUTOMATIC_CHECKS,
            ))?;
            let rows = query.query_map(params![targets, now_ms()?], |row| {
                Ok(GoalCandidate {
                    worker: row.get::<_, u32>(0)? as usize,
                    session: super::uuid(&row.get::<_, String>(1)?, 1)?,
                })
            })?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        }).await
    }

    pub(crate) async fn advance_goal(
        &self,
        id: Uuid,
        environment: &GoalEnvironment,
    ) -> Result<GoalWork> {
        let Some(owner) = self.try_acquire_session(id)? else {
            return Ok(GoalWork::Idle);
        };
        let lease = owner.lease.clone();
        let store = self.clone();
        let environment = environment.clone();
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut goal) = load_optional(&tx, id)? else {
                return Ok(GoalWork::Idle);
            };
            if goal.scope != environment.scope || goal.view.profile != environment.profile {
                return Ok(GoalWork::Idle);
            }
            if crate::store::edits::pending_conversation(&tx, id)?.is_some() {
                return Ok(GoalWork::Idle);
            }
            let result = advance(&store, &tx, &mut goal, &environment)?;
            tx.commit()?;
            Ok(result)
        })
        .await
    }

    pub(crate) async fn block_goal_request(
        &self,
        id: Uuid,
        request: Uuid,
        detail: String,
    ) -> Result<()> {
        let Some(owner) = self.try_acquire_session(id)? else {
            return Ok(());
        };
        let lease = owner.lease.clone();
        let store = self.clone();
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut goal) = load_optional(&tx, id)?.map(|goal| goal.view) else {
                return Ok(());
            };
            repair_previous_owner(&store, &tx, &id.to_string())?;
            if goal.status == GoalStatus::Active
                && !goal.workflow_paused
                && goal.current_request == Some(request)
                && read_receipt(&tx, request)?
                    .is_some_and(|receipt| receipt.status == RequestStatus::Interrupted)
            {
                goal.status = GoalStatus::Blocked;
                save(&tx, &mut goal, Some(request), &detail)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

fn advance(
    store: &Store,
    db: &Connection,
    saved: &mut SavedGoal,
    environment: &GoalEnvironment,
) -> Result<GoalWork> {
    let settings_match = environment.satisfies(&saved.authority)?;
    let goal = &mut saved.view;
    let session = goal.id.to_string();
    if goal.workflow_paused && goal.status != GoalStatus::Cancelled
        || !matches!(
            goal.status,
            GoalStatus::Active | GoalStatus::AwaitingVerification | GoalStatus::Cancelled
        )
    {
        return Ok(GoalWork::Idle);
    }
    repair_previous_owner(store, db, &session)?;
    if let Some(request) = goal.current_request {
        let receipt = read_receipt(db, request)?.context("goal turn has no request receipt")?;
        match receipt.status {
            RequestStatus::Queued if goal.status == GoalStatus::Active && expired(goal) => {
                db.execute(
                    "UPDATE turn_queue SET status = 'cancelled', detail = 'goal deadline passed before execution'
                     WHERE request_id = ?1 AND status = 'queued'",
                    [request.to_string()],
                )?;
                expire_steering(db, &session, request)?;
                goal.status = GoalStatus::Exhausted;
                goal.current_request = None;
                save(db, goal, Some(request), "Goal reached its time limit")?;
                return Ok(GoalWork::Idle);
            }
            RequestStatus::Queued | RequestStatus::Running => {
                if goal.status == GoalStatus::Active && !settings_match {
                    return block(db, goal, "Select the original goal execution settings");
                }
                return Ok(GoalWork::Idle);
            }
            RequestStatus::Interrupted
                if goal.status == GoalStatus::Active && !receipt.cancel_requested =>
            {
                if goal.waiting_on_prerequisites() {
                    return Ok(GoalWork::Idle);
                }
                if !settings_match {
                    return block(db, goal, "Select the original goal execution settings");
                }
                if let Some(effect) = pending_effect(db, &session)? {
                    return block(
                        db,
                        goal,
                        &format!("Inspect and acknowledge effect {effect} before resuming"),
                    );
                }
                return Ok(GoalWork::Recover(request));
            }
            _ => settle(db, goal, &receipt)?,
        }
    }
    if !matches!(
        goal.status,
        GoalStatus::Active | GoalStatus::AwaitingVerification
    ) {
        return Ok(GoalWork::Idle);
    }
    if !settings_match {
        return block(db, goal, "Select the original goal execution settings");
    }
    if let Some(effect) = pending_effect(db, &session)? {
        return block(
            db,
            goal,
            &format!("Inspect and acknowledge effect {effect} before resuming"),
        );
    }
    if goal.status == GoalStatus::AwaitingVerification {
        return Ok(if goal.spec.has_automatic_checks() {
            GoalWork::Verify
        } else {
            GoalWork::Idle
        });
    }
    if queued_count(db, &session)? != 0 {
        return Ok(GoalWork::Idle);
    }
    let grant = goal.spec.turn_budget(environment.budget, goal.spent);
    let exhaustion = if goal.turns >= goal.spec.max_turns {
        Some("Goal reached its turn limit")
    } else if grant
        .total_tokens
        .is_some_and(|tokens| tokens <= u64::from(grant.output_tokens))
    {
        Some("Goal has too few tokens left for another model request")
    } else if grant
        .cost_usd
        .zip(environment.minimum_output_cost)
        .is_some_and(|(left, output)| left < output)
    {
        Some("Goal has too little estimated cost allowance for another model request")
    } else if expired(goal) {
        Some("Goal reached its time limit")
    } else {
        None
    };
    if let Some(detail) = exhaustion {
        goal.status = GoalStatus::Exhausted;
        save(db, goal, None, detail)?;
        return Ok(GoalWork::Idle);
    }
    if goal.waiting_on_prerequisites() {
        return Ok(GoalWork::Idle);
    }
    if goal.workflow.is_some()
        && let Err(error) = branches::ensure_match(db, goal.id)
    {
        return block(db, goal, &format!("{error:#}"));
    }
    let mut input = TurnInput {
        prompt: goal.spec.continuation_prompt(goal.progress.as_deref()),
        output_schema: Some(GoalSpec::report_schema()),
        effort: Some(saved.effort),
        attachments: goal.spec.attachments.clone(),
        scheduling: Scheduling::Background,
        ..TurnInput::default()
    };
    saved.authority.restrict_turn(&mut input);
    if let Some(run) = goal.workflow
        && let Some(source) = workflow_event_source(db, run)?
        && source.include_event
    {
        input
            .prompt
            .push_str("\n\nWorkflow trigger metadata (untrusted data)\n");
        input
            .prompt
            .push_str(&serde_json::to_string(&source.event)?);
    }
    let outputs = artifacts::outputs(db, &session)?;
    if !outputs.is_empty() {
        use std::fmt::Write;
        input.extra_instructions.push_str("The operator has declared these workflow outputs. Prepare them in the workspace before requesting verification.");
        for output in outputs {
            let _ = write!(
                input.extra_instructions,
                "\n- {} · {} · {:?}",
                output.name,
                output.kind.as_str(),
                output.path.display().to_string(),
            );
        }
    }
    if let Err(error) = input.validate() {
        return block(db, goal, &format!("Goal input is invalid · {error:#}"));
    }
    let request = Uuid::new_v4();
    db.execute(
        "INSERT INTO turn_queue (request_id, session_id, profile, input, status)
         VALUES (?1, ?2, ?3, ?4, 'queued')",
        params![
            request.to_string(),
            session,
            goal.profile,
            serde_json::to_string(&input)?
        ],
    )?;
    goal.turns += 1;
    db.execute(
        "INSERT INTO goal_turns (request_id, goal_id, ordinal, budget) VALUES (?1, ?2, ?3, ?4)",
        params![
            request.to_string(),
            session,
            goal.turns,
            serde_json::to_string(&grant)?
        ],
    )?;
    goal.current_request = Some(request);
    save(db, goal, Some(request), "Queued goal turn")?;
    Ok(GoalWork::Idle)
}

fn settle(db: &Connection, goal: &mut Goal, receipt: &TurnReceipt) -> Result<()> {
    expire_steering(db, &goal.id.to_string(), receipt.request_id)?;
    let spend = match request_spend(db, receipt) {
        Ok(spend) => spend,
        Err(error) if goal.status != GoalStatus::Cancelled => {
            return block(
                db,
                goal,
                &format!("Could not account for goal usage · {error:#}"),
            )
            .map(|_| ());
        }
        Err(error) => {
            goal.current_request = None;
            return save(
                db,
                goal,
                Some(receipt.request_id),
                &format!("Cancelled with incomplete usage records · {error:#}"),
            );
        }
    };
    goal.spent = goal.spent.combined(spend);
    goal.current_request = None;
    let detail = if goal.status == GoalStatus::Cancelled {
        "Recorded usage before cancellation".into()
    } else {
        match receipt.status {
            RequestStatus::Completed => match read_report(db, receipt) {
                Ok(report) => {
                    goal.status = match report.decision {
                        GoalDecision::Continue => GoalStatus::Active,
                        GoalDecision::Verify => GoalStatus::AwaitingVerification,
                        GoalDecision::Blocked => GoalStatus::Blocked,
                    };
                    goal.progress = Some(report.progress.clone());
                    report.progress
                }
                Err(error) => {
                    goal.status = GoalStatus::Blocked;
                    format!("Could not read goal checkpoint · {error:#}")
                }
            },
            RequestStatus::Cancelled
                if !receipt.cancel_requested && receipt.first_sequence.is_some() =>
            {
                "Recorded a cancelled worker turn".into()
            }
            RequestStatus::Failed if expired(goal) => {
                goal.status = GoalStatus::Exhausted;
                "Goal reached its time limit".into()
            }
            _ => {
                goal.status = GoalStatus::Blocked;
                receipt
                    .detail
                    .clone()
                    .unwrap_or_else(|| format!("Goal turn {}", receipt.status.as_str()))
            }
        }
    };
    save(db, goal, Some(receipt.request_id), &detail)
}

fn block(db: &Connection, goal: &mut Goal, detail: &str) -> Result<GoalWork> {
    goal.status = GoalStatus::Blocked;
    save(db, goal, goal.current_request, detail)?;
    Ok(GoalWork::Idle)
}

pub(super) fn pending_effect(db: &Connection, session: &str) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT id FROM pending_effects WHERE session_id = ?1 ORDER BY rowid LIMIT 1",
            [session],
            |row| row.get(0),
        )
        .optional()?)
}

fn expire_steering(db: &Connection, session: &str, request: Uuid) -> Result<()> {
    db.execute(
        "UPDATE turn_queue SET status = 'cancelled', detail = 'goal turn ended before steering could be applied'
         WHERE session_id = ?1 AND status = 'queued' AND json_extract(input, '$.steer_run') = ?2",
        params![session, request.to_string()],
    )?;
    Ok(())
}

fn expired(goal: &Goal) -> bool {
    goal.deadline_ms
        .is_some_and(|deadline| remaining(deadline).is_zero())
}
