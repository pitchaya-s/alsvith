mod answer;
mod compaction;
mod context;
mod discovery;
mod dispatch;
mod inference;
mod limits;
mod meter;
mod pause;
mod recovery;
mod repetition;
mod steering;

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    Effect, Event, EventBody, EventSink, FinishObjection, Journal, MAX_PROMPT_MEDIA,
    MAX_REASONING_SUMMARY_BYTES, Media, Message, Model, ModelReply, ModelSpend, OutputContract,
    Prompt, ReasoningEffort, Reviewer, RunHistory, Tools,
};

pub use compaction::{CompactionMode, CompactionOutcome, CompactionPolicy, Compactor};
pub use context::ToolResultContext;
pub use limits::Budget;
pub use meter::RunAllowance;
pub use recovery::{Recovery, RecoveryCheckpoint};

use context::turn::TurnContext;
use discovery::ToolCatalog;
use inference::TurnInference;
use limits::{ExecutionLimits, wall_remaining};
use recovery::ActiveTurn;
use repetition::RepetitionGuard;

const MAX_PROMPT_BYTES: usize = 256 * 1024;

#[derive(Debug, Eq, PartialEq)]
pub enum RunOutcome {
    Completed(String),
    Blocked(String),
    Cancelled,
    Failed(String),
    NeedsReconciliation(String),
}

impl RunOutcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Completed(_) => "completed",
            Self::Blocked(_) => "blocked",
            Self::Cancelled => "cancelled",
            Self::Failed(_) => "failed",
            Self::NeedsReconciliation(_) => "needs_reconciliation",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Blocked(detail) | Self::Failed(detail) | Self::NeedsReconciliation(detail) => {
                Some(detail)
            }
            Self::Completed(_) | Self::Cancelled => None,
        }
    }
}

enum TurnResult {
    Completed(String),
    Stopped(RunOutcome),
    /// The run ended and its outcome is already in the journal.
    Recorded(RunOutcome),
}

impl From<RunOutcome> for TurnResult {
    fn from(outcome: RunOutcome) -> Self {
        Self::Stopped(outcome)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Planning {
    pub public_fetch: bool,
}

impl Planning {
    pub fn allows(self, effect: Effect) -> bool {
        matches!(
            effect,
            Effect::WorkspaceRead | Effect::LocalCompute | Effect::OperatorInput
        ) || (self.public_fetch && effect == Effect::PublicFetch)
    }
}

/// The saved draft a turn will revise or implement.
pub struct Run<'a> {
    pub session_id: Uuid,
    pub model: &'a dyn Model,
    pub tools: &'a dyn Tools,
    pub reviewer: &'a dyn Reviewer,
    pub journal: &'a dyn Journal,
    pub emit: EventSink,
    pub cancel: CancellationToken,
    pub instructions: &'a str,
    pub budget: Budget,
    pub planning: Option<Planning>,
    pub effort: ReasoningEffort,
    pub context_window: usize,
    pub tool_result_context: ToolResultContext,
    /// Identity of the runtime configuration required to recover this run.
    pub recovery_key: Option<String>,
}

impl Run<'_> {
    fn limits(&self) -> ExecutionLimits<'_> {
        ExecutionLimits {
            tools: self.tools,
            cancel: &self.cancel,
        }
    }

    pub async fn execute(
        &self,
        history: Vec<Message>,
        prompt: impl Into<Prompt>,
    ) -> Result<RunOutcome> {
        self.execute_with_id(Uuid::new_v4(), history, prompt).await
    }

    pub async fn execute_with_id(
        &self,
        id: Uuid,
        history: Vec<Message>,
        prompt: impl Into<Prompt>,
    ) -> Result<RunOutcome> {
        self.execute_with_output(id, history, prompt, None).await
    }

    pub async fn execute_with_output(
        &self,
        id: Uuid,
        history: Vec<Message>,
        prompt: impl Into<Prompt>,
        output: Option<&dyn OutputContract>,
    ) -> Result<RunOutcome> {
        self.execute_with_history(
            id,
            history.into(),
            prompt,
            output,
            &CompactionPolicy::default(),
        )
        .await
    }

    pub async fn execute_with_history(
        &self,
        id: Uuid,
        history: RunHistory,
        prompt: impl Into<Prompt>,
        output: Option<&dyn OutputContract>,
        compaction: &CompactionPolicy,
    ) -> Result<RunOutcome> {
        let mut allowance = self.allowance(
            Instant::now() + Duration::from_secs(self.budget.wall_seconds),
            ModelSpend::default(),
        )?;
        self.execute_before(id, history, prompt, output, compaction, &mut allowance)
            .await
    }

    /// Starts a run within both its own budget and an enclosing workflow deadline.
    pub async fn execute_before(
        &self,
        id: Uuid,
        history: RunHistory,
        prompt: impl Into<Prompt>,
        output: Option<&dyn OutputContract>,
        compaction: &CompactionPolicy,
        allowance: &mut RunAllowance,
    ) -> Result<RunOutcome> {
        let prompt = prompt.into();
        allowance.validate_for(self)?;
        self.budget.validate(self.context_window)?;
        compaction.validate()?;
        validate_prompt(&prompt.text)?;
        validate_media(&prompt.media)?;
        let now = Instant::now();
        allowance.deadline = allowance
            .deadline
            .min(now + Duration::from_secs(self.budget.wall_seconds));
        let time_left = allowance.deadline.saturating_duration_since(now);
        if time_left.is_zero() {
            return Ok(RunOutcome::Failed("turn exceeded its time limit".into()));
        }
        let start = self.event(
            id,
            EventBody::RunStarted {
                model: self.model.label().to_owned(),
                planning: self.planning.is_some(),
                recovery: self
                    .recovery_key
                    .as_ref()
                    .map(|key| {
                        RecoveryCheckpoint::new(key.clone(), time_left, allowance.operator_input)
                    })
                    .transpose()?,
            },
        );
        let input = self.event(
            id,
            EventBody::UserMessage {
                text: prompt.text.clone(),
                media: prompt.media.clone(),
            },
        );
        let sequences = self
            .journal
            .append_run_start(&start, &input)
            .await
            .context("could not record the run and its user message")?;
        self.emit_pair([start, input], sequences);

        self.finish(
            id,
            history,
            ActiveTurn::new(prompt),
            allowance,
            output,
            compaction,
        )
        .await
    }

    async fn finish(
        &self,
        id: Uuid,
        history: RunHistory,
        active: ActiveTurn,
        allowance: &mut RunAllowance,
        output: Option<&dyn OutputContract>,
        compaction: &CompactionPolicy,
    ) -> Result<RunOutcome> {
        let outcome = match self
            .advance(id, history, active, allowance, output, compaction)
            .await?
        {
            TurnResult::Completed(text) => return Ok(RunOutcome::Completed(text)),
            TurnResult::Recorded(outcome) => return Ok(outcome),
            TurnResult::Stopped(outcome) => outcome,
        };
        self.commit(
            id,
            EventBody::RunFinished {
                outcome: outcome.kind().into(),
                detail: outcome.detail().map(str::to_owned),
                structured_output: None,
            },
        )
        .await
        .with_context(|| match outcome.detail() {
            Some(detail) => format!("could not record {} run {id}: {detail}", outcome.kind()),
            None => format!("could not record {} run {id}", outcome.kind()),
        })?;
        Ok(outcome)
    }

    async fn advance(
        &self,
        id: Uuid,
        history: RunHistory,
        active: ActiveTurn,
        allowance: &mut RunAllowance,
        output: Option<&dyn OutputContract>,
        compaction: &CompactionPolicy,
    ) -> Result<TurnResult> {
        let deadline = allowance.deadline;
        let mut tools = self.tools.specifications();
        if !allowance.operator_input {
            tools.retain(|tool| !tool.needs_operator);
        }
        let schema = output.map(OutputContract::schema);
        let catalog = ToolCatalog::new(self.tools, &tools)?;
        let mut inference = TurnInference::new(self, id, schema, deadline)?;
        let mut history = TurnContext::new(
            history,
            active.prompt,
            inference.history_budget_bytes(0),
            self.tool_result_context,
            compaction,
        );
        let calls_used = active.progress.calls_used;
        let mut objections = active.progress.objections;
        let mut calls_remaining = self.budget.tool_calls.saturating_sub(calls_used);
        inference.restore_retries(active.progress.retries_used);
        let mut repetition = RepetitionGuard::new(
            self.budget.repeated_tool_batches,
            self.budget.tool_loop_cycle_length,
        );

        let wait = active
            .progress
            .retry_after
            .map(wall_remaining)
            .unwrap_or_default();
        let first_step = active.progress.replay(&mut history, &mut repetition);
        if first_step <= self.budget.steps
            && !wait.is_zero()
            && let Err(stop) = self
                .limits()
                .while_running(deadline, tokio::time::sleep(wait))
                .await
        {
            return Ok(stop.into());
        }
        if let Err(stop) = self.limits().check_limits(deadline) {
            return Ok(stop.into());
        }
        for step in first_step..=self.budget.steps {
            if let Err(stop) = self.limits().check_limits(deadline) {
                return Ok(stop.into());
            }
            if let Err(stop) = self.wait_for_resume(id, deadline).await? {
                return Ok(stop.into());
            }
            let steering = self.steering(id).await?;
            self.apply_steering(id, steering, &mut history, &mut repetition)?;
            let offered = catalog.offer(&history, inference.history_budget_bytes(0));
            let ModelReply {
                completion,
                mut reasoning_summary,
                ..
            } = match inference
                .step(&mut history, &offered.specs, step, &mut allowance.meter)
                .await?
            {
                Ok(response) => response,
                Err(stop) => return Ok(stop.into()),
            };
            reasoning_summary
                .truncate(reasoning_summary.floor_char_boundary(MAX_REASONING_SUMMARY_BYTES));
            if let Err(error) = completion.validate() {
                return Ok(RunOutcome::Failed(error.to_string()).into());
            }

            let mut structured = None;
            if completion.calls.is_empty() {
                if let Some(contract) = output {
                    match self
                        .limits()
                        .while_running(deadline, contract.validate(&completion.text))
                        .await
                    {
                        Ok(Ok(value)) => structured = Some(value),
                        Ok(Err(error)) => return Ok(RunOutcome::Failed(error.to_string()).into()),
                        Err(stop) => return Ok(stop.into()),
                    }
                }
                if let Err(stop) = self.limits().validate_scope(deadline).await {
                    return Ok(stop.into());
                }
            }
            let response = EventBody::ModelFinished {
                response: completion.clone(),
                reasoning_summary,
            };
            if completion.calls.is_empty() {
                let review = self
                    .limits()
                    .while_running(deadline, self.tools.finish_check(self.cancel.clone()))
                    .await;
                let objection = match review {
                    Ok(Ok(objection)) => objection,
                    Ok(Err(error)) => {
                        let detail = format!("a finish check could not run: {error:#}");
                        return self.end_after_reply(id, response, detail).await;
                    }
                    Err(stop) => return Ok(stop.into()),
                };
                if let Some(FinishObjection { check, feedback }) = objection {
                    let detail = if step == self.budget.steps {
                        Some(format!(
                            "finish check {check:?} did not pass and the turn has no steps left"
                        ))
                    } else if objections >= self.tools.finish_attempts() {
                        Some(match objections {
                            0 => format!("finish check {check:?} did not pass"),
                            _ => format!(
                                "finish check {check:?} still fails after sending the model back {objections} times"
                            ),
                        })
                    } else {
                        None
                    };
                    if let Some(detail) = detail {
                        return self.end_after_reply(id, response, detail).await;
                    }
                    objections += 1;
                    let mut reply = self.event(id, response);
                    let mut correction = self.event(
                        id,
                        EventBody::UserSteering {
                            request_id: Uuid::new_v4(),
                            text: feedback,
                            check: Some(check),
                        },
                    );
                    let [first, second] = self
                        .journal
                        .append_reply_and(&reply, &correction)
                        .await
                        .with_context(|| format!("could not record a finish check for run {id}"))?;
                    reply.sequence = Some(first);
                    correction.sequence = Some(second);
                    (self.emit)(reply);
                    history.record_reply(completion, Vec::new());
                    self.apply_steering(id, vec![correction], &mut history, &mut repetition)?;
                    continue;
                }
                match self
                    .commit_answer(id, response, structured, step < self.budget.steps)
                    .await?
                {
                    Some(steering) => {
                        history.record_reply(completion, Vec::new());
                        self.apply_steering(id, steering, &mut history, &mut repetition)?;
                        continue;
                    }
                    None => return Ok(TurnResult::Completed(completion.text)),
                }
            }
            self.commit(id, response).await?;
            if let Err(stop) = self.limits().check_limits(deadline) {
                self.skip_calls(id, &completion.calls, &stop).await?;
                return Ok(stop.into());
            }
            if completion.calls.len() > calls_remaining as usize || step == self.budget.steps {
                let stop = RunOutcome::Failed("agent step or tool budget exhausted".into());
                self.skip_calls(id, &completion.calls, &stop).await?;
                return Ok(stop.into());
            }
            calls_remaining -= completion.calls.len() as u32;
            if self.journal.steering_pending(id).await? {
                let results = self.skip_for_steering(id, &completion.calls).await?;
                history.record_reply(completion, results);
                continue;
            }
            let proposal = match repetition.check(&completion.calls) {
                Ok(proposal) => proposal,
                Err(stop) => {
                    self.skip_calls(id, &completion.calls, &stop).await?;
                    return Ok(stop.into());
                }
            };
            match self
                .dispatch_group(
                    id,
                    &completion.calls,
                    &offered,
                    deadline,
                    allowance.operator_input,
                )
                .await?
            {
                Ok(results) => {
                    repetition.record(proposal, &results);
                    history.record_reply(completion, results);
                }
                Err(stop) => return Ok(stop.into()),
            }
        }
        Ok(RunOutcome::Failed("agent step budget exhausted".into()).into())
    }

    async fn commit(&self, run_id: Uuid, body: EventBody) -> Result<()> {
        commit_event(self.journal, &self.emit, self.event(run_id, body)).await
    }

    /// Keep the model's last reply in the transcript and end the run as failed.
    async fn end_after_reply(
        &self,
        id: Uuid,
        reply: EventBody,
        detail: String,
    ) -> Result<TurnResult> {
        let reply = self.event(id, reply);
        let end = self.event(
            id,
            EventBody::RunFinished {
                outcome: "failed".into(),
                detail: Some(detail.clone()),
                structured_output: None,
            },
        );
        let sequences = self
            .journal
            .append_reply_and(&reply, &end)
            .await
            .with_context(|| format!("could not record failed run {id}: {detail}"))?;
        self.emit_pair([reply, end], sequences);
        Ok(TurnResult::Recorded(RunOutcome::Failed(detail)))
    }

    fn event(&self, run_id: Uuid, body: EventBody) -> Event {
        Event {
            session_id: self.session_id,
            run_id,
            sequence: None,
            body,
        }
    }
}

async fn commit_event(journal: &dyn Journal, emit: &EventSink, mut event: Event) -> Result<()> {
    event.sequence = Some(journal.append(&event).await?);
    emit(event);
    Ok(())
}

pub fn validate_prompt(prompt: &str) -> Result<()> {
    if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        bail!("prompt is empty or exceeds {MAX_PROMPT_BYTES} bytes");
    }
    Ok(())
}

pub fn validate_media(media: &[Media]) -> Result<()> {
    if media.len() > MAX_PROMPT_MEDIA {
        bail!("a prompt carries at most {MAX_PROMPT_MEDIA} pictures and documents");
    }
    media.iter().try_for_each(Media::validate)
}
