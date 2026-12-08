use std::collections::HashMap;

use anyhow::{Context, Result, bail, ensure};
use uuid::Uuid;

use crate::{ActionResult, EventBody, Status, ToolBatchState};

use super::{Progress, Replayed, batch::ToolBatch};

#[derive(Default)]
pub(super) struct Replay {
    batch: Option<ToolBatch>,
    responded: bool,
}

impl Replay {
    pub(super) fn record(
        &mut self,
        event: EventBody,
        progress: &mut Progress,
        reconciled: &HashMap<Uuid, bool>,
    ) -> Result<()> {
        match event {
            EventBody::ModelStarted { step, .. } => {
                self.settle_batch(progress)?;
                ensure!(
                    step == progress.step + 1
                        || (step != 0 && step == progress.step && !self.responded),
                    "invalid model step in recovery journal"
                );
                progress.step = step;
                progress.retry_after = None;
                self.responded = false;
            }
            EventBody::ModelRetryScheduled {
                step,
                retry_after_unix_ms,
                ..
            } => {
                self.record_retry(step, progress)?;
                progress.retry_after = retry_after_unix_ms;
            }
            EventBody::ContextOverflowRetry {
                step,
                input_budget_bytes,
                ..
            } => {
                self.record_retry(step, progress)?;
                progress.retry_after = None;
                if let Some(budget) = input_budget_bytes {
                    progress.input_budget = Some(
                        progress
                            .input_budget
                            .map_or(budget, |prior| prior.min(budget)),
                    );
                }
            }
            EventBody::ContextCompactionStarted { .. } => {
                progress.attempted_compaction = true;
            }
            EventBody::ModelFinished { response, .. } => {
                ensure!(
                    progress.step != 0 && !self.responded,
                    "unexpected model reply in recovery journal"
                );
                self.responded = true;
                progress.retry_after = None;
                progress.calls_used += response.calls.len() as u32;
                self.batch = Some(ToolBatch::new(response));
            }
            EventBody::UserSteering { text, check, .. } => {
                self.settle_batch(progress)?;
                progress.objections += u32::from(check.is_some());
                progress.messages.push(Replayed::Steering(text));
            }
            EventBody::RunRecovered { next_step, .. } => {
                self.settle_batch(progress)?;
                ensure!(
                    next_step == progress.step + 1,
                    "invalid recovery step in journal"
                );
            }
            EventBody::RunPaused | EventBody::RunResumed => ensure!(
                self.batch.as_ref().is_none_or(ToolBatch::is_idle),
                "cannot pause execution while an interaction or tool action is live"
            ),
            EventBody::ToolFinished { id, mut result } => {
                if result.status == Status::Uncertain {
                    ensure!(
                        id.is_some_and(|id| reconciled.contains_key(&id)),
                        "tool effect requires acknowledgement before recovery"
                    );
                }
                if id.and_then(|id| reconciled.get(&id)) == Some(&true) {
                    result.mark_restored();
                }
                self.batch()?
                    .record(EventBody::ToolFinished { id, result })?;
            }
            EventBody::RunStarted { .. }
            | EventBody::UserMessage { .. }
            | EventBody::RunFinished { .. } => {
                bail!("recovery requires a single unfinished run");
            }
            body => match &mut self.batch {
                Some(batch) => batch.record(body)?,
                None => {
                    ToolBatchState::default().record(&[], &body)?;
                }
            },
        }
        Ok(())
    }

    fn batch(&mut self) -> Result<&mut ToolBatch> {
        self.batch
            .as_mut()
            .context("tool event has no model proposal")
    }

    fn record_retry(&self, step: u32, progress: &mut Progress) -> Result<()> {
        ensure!(
            step != 0 && step == progress.step && !self.responded,
            "invalid model retry in recovery journal"
        );
        progress.retries_used += 1;
        Ok(())
    }

    fn settle_batch(&mut self, progress: &mut Progress) -> Result<()> {
        if let Some(batch) = self.batch.take() {
            ensure!(
                batch.remaining().is_empty() && batch.is_idle(),
                "incomplete tool batch before the next execution boundary"
            );
            progress
                .messages
                .push(Replayed::Reply(batch.reply, batch.receipts));
        }
        Ok(())
    }

    pub(super) fn close(
        &mut self,
        progress: &mut Progress,
        reconciled: &HashMap<Uuid, bool>,
        observations: HashMap<Uuid, ActionResult>,
    ) -> Result<Vec<EventBody>> {
        let mut boundary = Vec::new();
        if let Some(batch) = &mut self.batch {
            batch.close_interrupted(reconciled, observations, &mut boundary)?;
        }
        self.settle_batch(progress)?;
        Ok(boundary)
    }
}
