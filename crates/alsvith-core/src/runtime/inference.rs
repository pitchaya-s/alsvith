use std::time::Duration;

use anyhow::Result;
use serde_json::Value;
use tokio::time::{Instant, sleep_until};
use uuid::Uuid;

use crate::{
    ContextUsage, Event, EventBody, Inference, ModelContextOverflow, ModelDelta, ModelPurpose,
    ModelReply, ModelUnavailable, ToolSpec, model::encoded_bytes,
};

use super::{
    Run, RunOutcome,
    context::turn::TurnContext,
    limits::wall_deadline,
    meter::{DispatchFailure, Meter, ModelRequest},
};

pub(super) struct TurnInference<'a, 'run> {
    run: &'a Run<'run>,
    run_id: Uuid,
    schema: Option<&'a Value>,
    deadline: Instant,
    overhead_bytes: usize,
    retries_remaining: u32,
}

enum AttemptFailure {
    Journal(anyhow::Error),
    Stopped(RunOutcome),
    Overflow,
}

impl From<RunOutcome> for AttemptFailure {
    fn from(outcome: RunOutcome) -> Self {
        Self::Stopped(outcome)
    }
}

impl<'a, 'run> TurnInference<'a, 'run> {
    pub(super) fn new(
        run: &'a Run<'run>,
        run_id: Uuid,
        schema: Option<&'a Value>,
        deadline: Instant,
    ) -> Result<Self> {
        let overhead_bytes = encoded_bytes(run.instructions)?
            + schema.map(encoded_bytes).transpose()?.unwrap_or_default();
        Ok(Self {
            run,
            run_id,
            schema,
            deadline,
            overhead_bytes,
            retries_remaining: run.budget.model_retries,
        })
    }

    pub(super) fn history_budget_bytes(&self, tool_bytes: usize) -> usize {
        (self.run.context_window - self.run.budget.output_tokens as usize)
            .saturating_mul(3)
            .saturating_sub(self.overhead_bytes + tool_bytes)
    }

    pub(super) fn restore_retries(&mut self, used: u32) {
        self.retries_remaining = self.retries_remaining.saturating_sub(used);
    }

    pub(super) async fn step(
        &mut self,
        history: &mut TurnContext<'_>,
        tools: &[ToolSpec],
        step: u32,
        meter: &mut Meter,
    ) -> Result<Result<ModelReply, RunOutcome>> {
        let tool_bytes = encoded_bytes(tools)?;
        history.update_input_budget(self.history_budget_bytes(tool_bytes));
        loop {
            let context = match history
                .project(self.run, self.run_id, self.deadline, meter)
                .await?
            {
                Ok(context) => context,
                Err(outcome) => return Ok(Err(outcome)),
            };
            let input_bytes = self.overhead_bytes + tool_bytes + context.encoded_bytes;
            let estimate = input_bytes.div_ceil(3);
            self.run
                .commit(
                    self.run_id,
                    EventBody::ModelStarted {
                        step,
                        context: Some(ContextUsage {
                            estimated_input_tokens: estimate,
                            window: self.run.context_window,
                            reserved_output: self.run.budget.output_tokens,
                            excerpted_tool_results: context.excerpted_tool_results,
                            checkpoint_through_sequence: context.checkpoint_through_sequence,
                        }),
                    },
                )
                .await?;
            let request = Inference {
                instructions: self.run.instructions,
                history: history.messages(&context),
                tools,
                max_output_tokens: self.run.budget.output_tokens,
                effort: self.run.effort,
                output_schema: self.schema,
            };
            match self.attempt(step, request, input_bytes, meter).await {
                Ok(completion) => return Ok(Ok(completion)),
                Err(AttemptFailure::Journal(error)) => return Err(error),
                Err(AttemptFailure::Stopped(outcome)) => return Ok(Err(outcome)),
                Err(AttemptFailure::Overflow) => {
                    if self.retries_remaining == 0 {
                        return Ok(Err(RunOutcome::Failed(format!(
                            "{ModelContextOverflow}. The turn has no model retries left"
                        ))));
                    }
                    if !history.shrink(context.encoded_bytes)? {
                        return Ok(Err(RunOutcome::Failed(format!(
                            "{ModelContextOverflow}. The current prompt and tool context cannot be reduced further. Use smaller inputs or a larger-context model"
                        ))));
                    }
                    self.retries_remaining -= 1;
                    self.run
                        .commit(
                            self.run_id,
                            EventBody::ContextOverflowRetry {
                                step,
                                estimated_input_tokens: estimate,
                                input_budget_bytes: Some(history.input_budget_bytes()),
                            },
                        )
                        .await?;
                }
            }
        }
    }

    async fn attempt(
        &mut self,
        step: u32,
        inference: Inference<'_>,
        input_bytes: usize,
        meter: &mut Meter,
    ) -> Result<ModelReply, AttemptFailure> {
        let mut retries = 0;
        let deadline = self.deadline;
        let run_id = self.run_id;
        let dispatch = self.run.model_dispatch(run_id, deadline);
        let tools = inference.tools;
        loop {
            self.run
                .wait_for_resume(run_id, deadline)
                .await
                .map_err(|error| {
                    RunOutcome::Failed(format!("could not check request pause: {error}"))
                })??;
            let session_id = self.run.session_id;
            let emit = &self.run.emit;
            let mut streamed = false;
            let stream_text = inference.output_schema.is_none();
            let result = dispatch
                .generate(
                    meter,
                    ModelRequest {
                        purpose: ModelPurpose::Inference,
                        input_bytes,
                        inference,
                        sink: Box::new(|delta| {
                            streamed = true;
                            let body = match delta {
                                ModelDelta::Text(text) if stream_text => EventBody::TextDelta {
                                    text: text.to_owned(),
                                    step,
                                },
                                ModelDelta::ReasoningSummary(text) => {
                                    EventBody::ReasoningSummaryDelta {
                                        text: text.to_owned(),
                                        step,
                                    }
                                }
                                ModelDelta::ToolCallProgress {
                                    index,
                                    name,
                                    argument_bytes,
                                } => EventBody::ToolCallProgress {
                                    step,
                                    index,
                                    name: tools
                                        .iter()
                                        .find(|tool| tool.name == name)
                                        .map(|tool| tool.name.clone()),
                                    argument_bytes,
                                },
                                ModelDelta::Text(_) => return,
                            };
                            emit(Event {
                                session_id,
                                run_id,
                                sequence: None,
                                body,
                            });
                        }),
                        timeout: None,
                    },
                )
                .await
                .map_err(AttemptFailure::Journal)?;
            let error = match result {
                Ok(completion) => return Ok(completion),
                Err(DispatchFailure::Stopped(stop)) => return Err(stop.into()),
                Err(DispatchFailure::Budget(detail)) => {
                    return Err(RunOutcome::Failed(detail).into());
                }
                Err(DispatchFailure::Model(error)) => error,
            };
            self.run.limits().check_limits(deadline)?;
            if error.is::<ModelContextOverflow>() && !streamed {
                return Err(AttemptFailure::Overflow);
            }

            let failure = || {
                if retries == 0 {
                    RunOutcome::Failed(error.to_string()).into()
                } else {
                    RunOutcome::Failed(format!(
                        "model request failed after {} attempts: {error}",
                        retries + 1
                    ))
                    .into()
                }
            };
            let Some(unavailable) = error.downcast_ref::<ModelUnavailable>() else {
                return Err(failure());
            };
            if streamed || self.retries_remaining == 0 {
                return Err(failure());
            }

            let backoff = retry_backoff(retries);
            let delay = unavailable
                .retry_after()
                .map_or(backoff, |after| after.max(backoff));
            let now = Instant::now();
            if delay >= deadline.saturating_duration_since(now) {
                return Err(RunOutcome::Failed(format!(
                    "model retry would exceed the turn time limit: {error}"
                ))
                .into());
            }
            self.run
                .commit(
                    run_id,
                    EventBody::ModelRetryScheduled {
                        step,
                        attempt: retries + 2,
                        wait_millis: u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                        retry_after_unix_ms: wall_deadline(delay),
                    },
                )
                .await
                .map_err(|error| {
                    RunOutcome::Failed(format!("could not record model retry: {error}"))
                })?;
            self.run
                .limits()
                .while_running(deadline, sleep_until(now + delay))
                .await?;
            self.retries_remaining -= 1;
            retries += 1;
        }
    }
}

fn retry_backoff(retries: u32) -> Duration {
    let ceiling_ms = 250_u64 << retries;
    let floor_ms = ceiling_ms / 2;
    let random = Uuid::new_v4().as_u128() as u64;
    Duration::from_millis(floor_ms + random % (floor_ms + 1))
}
