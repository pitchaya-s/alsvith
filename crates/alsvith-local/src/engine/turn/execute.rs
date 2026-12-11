use std::time::Duration;

use crate::session::QueuedTurn;
use alsvith_core::{OutputContract, Prompt, Rule, Run, RunHistory, RunOutcome, Tools};
use anyhow::{Context, Result, ensure};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    engine::delegation::DelegatingTools,
    output::JsonOutput,
    store::{goals::GoalTurn, queue::OwnedQueue},
};

use super::{Engine, Invocation, RunSignals, TurnStart, review::REVIEW_INSTRUCTIONS};

impl Engine {
    pub(super) async fn execute_queued(
        &self,
        queue: &OwnedQueue<'_, '_>,
        mut turn: QueuedTurn,
        history: RunHistory,
        signals: RunSignals,
        start: TurnStart,
    ) -> Result<RunOutcome> {
        let interrupted = matches!(start, TurnStart::Interrupted(_));
        if signals.cancel.is_cancelled() {
            ensure!(!interrupted, "recovery was cancelled before execution");
            return Ok(RunOutcome::Cancelled);
        }
        if let Err(error) = self.toolbox.validate_scope().await {
            if interrupted {
                return Err(error);
            }
            return Ok(RunOutcome::Blocked(error.to_string()));
        }
        let goal = queue.owner.goal_turn(turn.request_id).await?;
        if let Some(goal) = &goal {
            if !self.matches_goal_authority(&goal.authority)? {
                let message = "select the original goal execution settings";
                ensure!(!interrupted, "{message}");
                return Ok(RunOutcome::Blocked(message.into()));
            }
            // Older goal turns can only reach this point with a matching local catalog.
            turn.input.mcp_servers.get_or_insert_with(Default::default);
        }
        let engine = self
            .with_admitted_authority(&turn.input, &signals.cancel)
            .await?;
        if signals.cancel.is_cancelled() {
            ensure!(!interrupted, "recovery was cancelled before execution");
            return Ok(RunOutcome::Cancelled);
        }
        engine.report_new_mcp_failures(self, queue.owner.id, turn.request_id, &signals.emit);
        engine
            .run_admitted_turn(queue, turn, history, signals, start, goal)
            .await
    }

    async fn run_admitted_turn(
        &self,
        queue: &OwnedQueue<'_, '_>,
        turn: QueuedTurn,
        history: RunHistory,
        signals: RunSignals,
        start: TurnStart,
        goal: Option<GoalTurn>,
    ) -> Result<RunOutcome> {
        let owner = queue.owner;
        let session = owner.id;
        let interrupted = matches!(start, TurnStart::Interrupted(_));
        let recovered = match start {
            TurnStart::New => None,
            TurnStart::Interrupted(recovered) => recovered,
        };
        let Invocation {
            mut prompt,
            mut extra_instructions,
            workspace_skill_sources,
            subsequent,
            attachments,
            pictures,
            excerpts,
            output_schema,
            effort,
            planning,
            code_review,
            ..
        } = turn.input;
        if !workspace_skill_sources.is_empty() {
            ensure!(
                self.toolbox.policy().workspace_read != Rule::Deny,
                "the active policy withholds workspace skill instructions"
            );
            let workspace = self
                .toolbox
                .workspace()
                .context("workspace skill instructions need a workspace")?;
            for source in &workspace_skill_sources {
                workspace.validate_path(source)?;
                workspace.require_automatic_read(source)?;
            }
        }
        let output = JsonOutput::prepare(output_schema).await?;
        let turn_budget = goal
            .as_ref()
            .map_or(self.agent.budgets, |grant| grant.budget);
        let memory = self.relevant_memory(&prompt).await?;
        let artifact_inputs = goal.as_ref().is_some_and(|goal| goal.artifact_inputs);
        let mut media = Vec::new();
        if let Some(target) = &code_review {
            self.code_review_workspace(self.toolbox.policy())?;
            if recovered.is_none() {
                let patch = tokio::select! {
                    _ = signals.cancel.cancelled() => return Ok(RunOutcome::Cancelled),
                    patch = self.code_review_context(target, turn_budget) => patch?,
                };
                prompt.push_str(&patch);
            }
            extra_instructions.push_str("\n\n");
            extra_instructions.push_str(REVIEW_INSTRUCTIONS);
        }
        if recovered.is_none() {
            let context = self
                .toolbox
                .turn_context(&prompt, signals.cancel.clone())
                .await?;
            prompt.push_str(&context);
        }
        if recovered.is_none()
            && (!attachments.is_empty()
                || !pictures.is_empty()
                || !excerpts.is_empty()
                || artifact_inputs)
        {
            let sources = self
                .turn_sources(owner, attachments, pictures, excerpts, artifact_inputs)
                .await?;
            prompt.push_str(&sources.text);
            media = sources.media;
        }
        let instructions = self.context.assemble(
            &self.agent.context,
            self.guidance_workspace(),
            &memory,
            &extra_instructions,
        )?;
        let mut toolbox = planning.map_or_else(
            || self.toolbox.clone(),
            |mode| self.toolbox.for_planning(mode),
        );
        toolbox.begin_turn();
        toolbox.set_edit_recorder(owner.edit_recorder(self.config.settings.workspace.edit_history));
        let (budget, delegation) = match self.delegation_policy().filter(|_| {
            code_review.is_none()
                && planning.is_none()
                && self.toolbox.delegation_permission() != Rule::Deny
        }) {
            Some(policy) => {
                let (budget, child) = policy.reserve(turn_budget)?;
                (
                    budget,
                    Some(DelegatingTools::new(
                        self,
                        &toolbox,
                        session,
                        turn.request_id,
                        policy,
                        child,
                        recovered
                            .as_ref()
                            .map_or(0, |checkpoint| checkpoint.children_used),
                    )),
                )
            }
            None => (turn_budget, None),
        };
        let tools: &dyn Tools = match delegation.as_ref() {
            Some(delegation) => delegation,
            None => &toolbox,
        };
        let mut run = Run {
            session_id: session,
            model: self.model.as_ref(),
            tools,
            reviewer: signals.reviewer.as_ref(),
            journal: owner,
            emit: signals.emit,
            cancel: signals.cancel,
            instructions: &instructions,
            budget,
            planning,
            effort: effort.unwrap_or_default(),
            context_window: self.context_window,
            tool_result_context: self.agent.context.tool_results,
            recovery_key: None,
        };
        run.recovery_key = Some(self.recovery_key(&run, code_review.is_some())?);
        let output = output.as_ref().map(|schema| schema as &dyn OutputContract);
        let compaction = &self.agent.context.compaction;
        if let Some(checkpoint) = &recovered {
            run.validate_checkpoint(&checkpoint.initial, compaction)?;
            if let Some(stage) = &checkpoint.active {
                run.validate_recovery(stage, compaction)?;
            }
        }
        let wall_time = Duration::from_secs(run.budget.wall_seconds);
        let wall_time = goal
            .and_then(|grant| grant.deadline_ms)
            .map_or(wall_time, |deadline| {
                wall_time.min(crate::store::goals::remaining(deadline))
            });
        let (deadline, completed, active, spent, initial) = match recovered {
            Some(checkpoint) => (
                Instant::now() + checkpoint.initial.time_left().min(wall_time),
                checkpoint.completed,
                checkpoint.active,
                checkpoint.model_spend,
                Some(checkpoint.initial),
            ),
            None => (
                Instant::now() + wall_time,
                0,
                None,
                Default::default(),
                None,
            ),
        };
        let mut allowance = run.allowance(deadline, spent)?;
        if let Some(checkpoint) = initial.as_ref() {
            allowance.restore_operator_input(checkpoint);
        }
        if interrupted {
            ensure!(
                !run.cancel.is_cancelled(),
                "recovery was cancelled before execution"
            );
            queue.claim_interrupted(turn.request_id).await?;
        }
        let mut subsequent = subsequent
            .into_iter()
            .skip(completed.saturating_sub(usize::from(active.is_none())));
        let mut outcome = if let Some(stage) = active {
            run.recover(history, stage, output, compaction, &mut allowance)
                .await?
        } else {
            let (id, prompt, output) = if completed == 0 {
                (
                    turn.request_id,
                    Prompt {
                        text: prompt,
                        media,
                    },
                    output,
                )
            } else {
                (
                    Uuid::new_v4(),
                    subsequent
                        .next()
                        .context("workflow has no remaining stage")?
                        .into(),
                    None,
                )
            };
            run.execute_before(id, history, prompt, output, compaction, &mut allowance)
                .await?
        };
        for step in subsequent {
            if !matches!(outcome, RunOutcome::Completed(_)) {
                break;
            }
            if run.cancel.is_cancelled() {
                return Ok(RunOutcome::Cancelled);
            }
            outcome = run
                .execute_before(
                    Uuid::new_v4(),
                    self.history(owner).await?,
                    step,
                    None,
                    &self.agent.context.compaction,
                    &mut allowance,
                )
                .await?;
        }
        Ok(outcome)
    }
}
