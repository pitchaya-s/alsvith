use anyhow::Result;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    CompactionMode, CompactionOutcome, CompactionPolicy, Completion, ContextCheckpoint, EventBody,
    Message, Prompt, Run, RunHistory, RunOutcome, ToolResult,
};

use super::{FittedContext, ToolResultContext, fit_with_checkpoint, settled_history};
use crate::runtime::meter::Meter;

pub(in crate::runtime) struct TurnContext<'a> {
    messages: Vec<Message>,
    /// Only the prior journal messages have positions. The active turn stays intact.
    positions: Vec<Option<i64>>,
    checkpoint: Option<ContextCheckpoint>,
    invalid_messages: usize,
    reported_omissions: usize,
    attempted_compaction: bool,
    input_bytes: usize,
    overflow_budget: Option<usize>,
    tool_results: ToolResultContext,
    policy: &'a CompactionPolicy,
}

impl<'a> TurnContext<'a> {
    pub(in crate::runtime) fn new(
        history: RunHistory,
        prompt: Prompt,
        input_bytes: usize,
        tool_results: ToolResultContext,
        policy: &'a CompactionPolicy,
    ) -> Self {
        let (records, invalid_messages) = settled_history(history.messages);
        let (positions, mut messages): (Vec<_>, Vec<_>) = records
            .into_iter()
            .map(|record| (record.sequence, record.message))
            .unzip();
        messages.push(prompt.into());
        let summarize = policy.mode == CompactionMode::Summarize;
        Self {
            messages,
            positions,
            checkpoint: history.checkpoint.filter(|_| summarize),
            invalid_messages,
            reported_omissions: 0,
            attempted_compaction: !summarize,
            input_bytes,
            overflow_budget: None,
            tool_results,
            policy,
        }
    }

    pub(in crate::runtime) async fn project(
        &mut self,
        run: &Run<'_>,
        id: Uuid,
        deadline: Instant,
        meter: &mut Meter,
    ) -> Result<Result<FittedContext, RunOutcome>> {
        let mut projection = fit_with_checkpoint(
            &self.messages,
            self.positions.len(),
            self.input_bytes,
            self.tool_results,
            self.checkpoint.as_ref(),
        )?;
        if !self.attempted_compaction
            && let Some(fitted) = projection.as_ref()
        {
            let cut = fitted.omitted.min(self.positions.len());
            let compactor = run.compactor();
            if let Some(request) = compactor.prepare(
                &self.messages[..cut],
                &self.positions[..cut],
                self.checkpoint.as_ref(),
                self.policy,
            )? {
                if let Err(stop) = run.wait_for_resume(id, deadline).await? {
                    return Ok(Err(stop));
                }
                self.attempted_compaction = true;
                let covered = request.covered_messages;
                match compactor
                    .compact(id, request, self.policy, deadline, meter)
                    .await?
                {
                    CompactionOutcome::Compacted(checkpoint) => {
                        self.messages.drain(..covered);
                        self.positions.drain(..covered);
                        self.checkpoint = Some(checkpoint);
                        self.reported_omissions = 0;
                        projection = fit_with_checkpoint(
                            &self.messages,
                            self.positions.len(),
                            self.input_bytes,
                            self.tool_results,
                            self.checkpoint.as_ref(),
                        )?;
                    }
                    CompactionOutcome::Failed(_) | CompactionOutcome::NothingToCompact => {}
                    CompactionOutcome::Stopped(stop) => return Ok(Err(stop)),
                }
            }
        }
        let Some(fitted) = projection else {
            return Ok(Err(RunOutcome::Failed(
                "current turn exceeds the model context budget. Use a shorter prompt, narrower tool requests, or a larger context window".into(),
            )));
        };
        let omitted = self.invalid_messages + fitted.omitted;
        if omitted > self.reported_omissions {
            self.reported_omissions = omitted;
            run.commit(
                id,
                EventBody::ContextCompacted {
                    omitted_messages: omitted,
                },
            )
            .await?;
        }
        Ok(Ok(fitted))
    }

    pub(in crate::runtime) fn messages<'s>(
        &'s self,
        projection: &'s FittedContext,
    ) -> &'s [Message] {
        projection.messages(&self.messages)
    }

    pub(in crate::runtime) fn input_budget_bytes(&self) -> usize {
        self.input_bytes
    }

    pub(in crate::runtime) fn update_input_budget(&mut self, budget: usize) {
        self.input_bytes = budget.min(self.overflow_budget.unwrap_or(usize::MAX));
    }

    pub(in crate::runtime) fn tool_results<'s>(
        &'s self,
        name: &'s str,
    ) -> impl Iterator<Item = &'s ToolResult> {
        self.messages.iter().rev().filter_map(move |message| {
            let Message::Tool { result } = message else {
                return None;
            };
            (result.name == name).then_some(result)
        })
    }

    pub(in crate::runtime) fn restore_projection(
        &mut self,
        input_budget: Option<usize>,
        attempted_compaction: bool,
    ) {
        if let Some(budget) = input_budget {
            self.input_bytes = self.input_bytes.min(budget);
            self.overflow_budget = Some(budget);
        }
        self.attempted_compaction |= attempted_compaction;
    }

    /// Keep the active turn intact and require the next projection to be smaller.
    pub(in crate::runtime) fn shrink(&mut self, rejected_bytes: usize) -> Result<bool> {
        let limits = [
            rejected_bytes.saturating_sub(rejected_bytes.div_ceil(4)),
            rejected_bytes.saturating_sub(1),
        ];
        for limit in limits.map(|limit| limit.min(self.input_bytes)) {
            if fit_with_checkpoint(
                &self.messages,
                self.positions.len(),
                limit,
                self.tool_results,
                self.checkpoint.as_ref(),
            )?
            .is_some()
            {
                self.input_bytes = limit;
                self.overflow_budget = Some(limit);
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::runtime) fn record_reply(
        &mut self,
        response: Completion,
        results: Vec<ToolResult>,
    ) {
        self.messages.push(Message::Assistant { response });
        self.messages
            .extend(results.into_iter().map(|result| Message::Tool { result }));
    }

    pub(in crate::runtime) fn record_steering(&mut self, text: String) {
        self.messages.push(Message::user(text));
    }
}
