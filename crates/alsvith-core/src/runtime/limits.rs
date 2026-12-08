use std::{
    future::Future,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::{Instant, sleep, sleep_until};

use crate::{Tools, Usd, tools::MAX_TOOL_CALLS};
use tokio_util::sync::CancellationToken;

use super::RunOutcome;

const MAX_MODEL_RETRIES: u32 = 5;

pub(super) fn wall_deadline(allowance: Duration) -> Option<u64> {
    SystemTime::now()
        .checked_add(allowance)?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

pub(super) fn wall_remaining(deadline_ms: u64) -> Duration {
    UNIX_EPOCH
        .checked_add(Duration::from_millis(deadline_ms))
        .and_then(|expiry| expiry.duration_since(SystemTime::now()).ok())
        .unwrap_or_default()
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Budget {
    pub steps: u32,
    pub tool_calls: u32,
    pub wall_seconds: u64,
    pub output_tokens: u32,
    /// Cumulative allowance for input and output across all model requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    /// Cumulative estimated model charge in USD.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<Usd>,
    /// Additional inference attempts shared across a turn. Zero disables retries.
    pub model_retries: u32,
    /// Repetitions of an unchanged tool sequence. Zero disables the guard.
    pub repeated_tool_batches: u32,
    /// Number of batches the repetition guard considers in one cycle.
    pub tool_loop_cycle_length: u32,
    /// Maximum width of a consecutive group of independent workspace reads.
    pub parallel_workspace_reads: u32,
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            steps: 12,
            tool_calls: 24,
            wall_seconds: 300,
            output_tokens: 2048,
            total_tokens: None,
            cost_usd: None,
            model_retries: 2,
            repeated_tool_batches: 3,
            tool_loop_cycle_length: 4,
            parallel_workspace_reads: 4,
        }
    }
}

impl Budget {
    pub fn constrained_by(self, parent: Self) -> Self {
        let repeated_tool_batches = match (self.repeated_tool_batches, parent.repeated_tool_batches)
        {
            (0, limit) | (limit, 0) => limit,
            (own, limit) => own.min(limit),
        };
        Self {
            steps: self.steps.min(parent.steps),
            tool_calls: self.tool_calls.min(parent.tool_calls),
            wall_seconds: self.wall_seconds.min(parent.wall_seconds),
            output_tokens: self.output_tokens.min(parent.output_tokens),
            total_tokens: intersect(self.total_tokens, parent.total_tokens),
            cost_usd: intersect(self.cost_usd, parent.cost_usd),
            model_retries: self.model_retries.min(parent.model_retries),
            repeated_tool_batches,
            tool_loop_cycle_length: self
                .tool_loop_cycle_length
                .min(parent.tool_loop_cycle_length),
            parallel_workspace_reads: self
                .parallel_workspace_reads
                .min(parent.parallel_workspace_reads),
        }
    }

    pub fn validate(self, context_window: usize) -> Result<()> {
        if !(1..=64).contains(&self.steps)
            || self.tool_calls > MAX_TOOL_CALLS
            || self.model_retries > MAX_MODEL_RETRIES
            || self.repeated_tool_batches > 16
            || !(1..=16).contains(&self.tool_loop_cycle_length)
            || !(1..=16).contains(&self.parallel_workspace_reads)
            || !(1..=3600).contains(&self.wall_seconds)
            || !(128..=16_384).contains(&self.output_tokens)
            || self.total_tokens == Some(0)
            || !(1024..=2_000_000).contains(&context_window)
            || context_window.saturating_sub(self.output_tokens as usize) < 512
        {
            bail!("budgets exceed supported ranges or leave too little input context");
        }
        Ok(())
    }
}

fn intersect<T: Ord>(own: Option<T>, parent: Option<T>) -> Option<T> {
    match (own, parent) {
        (Some(own), Some(parent)) => Some(own.min(parent)),
        (own, parent) => own.or(parent),
    }
}

pub(super) struct ExecutionLimits<'a> {
    pub tools: &'a dyn Tools,
    pub cancel: &'a CancellationToken,
}

impl ExecutionLimits<'_> {
    pub(super) async fn validate_scope(&self, deadline: Instant) -> Result<(), RunOutcome> {
        let validation = self
            .within_deadline(deadline, self.tools.validate_scope())
            .await?;
        self.check_limits(deadline)?;
        validation.map_err(|error| RunOutcome::Blocked(error.to_string()))
    }

    pub(super) async fn while_running<T>(
        &self,
        deadline: Instant,
        task: impl Future<Output = T>,
    ) -> Result<T, RunOutcome> {
        self.within_deadline(deadline, async {
            tokio::select! {
                biased;
                stop = self.wait_for_scope_change() => Err(stop),
                result = task => Ok(result),
            }
        })
        .await?
    }

    pub(super) async fn within_deadline<T>(
        &self,
        deadline: Instant,
        task: impl Future<Output = T>,
    ) -> Result<T, RunOutcome> {
        self.check_limits(deadline)?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(RunOutcome::Cancelled),
            _ = sleep_until(deadline) => Err(deadline_reached()),
            result = task => Ok(result),
        }
    }

    pub(super) fn check_limits(&self, deadline: Instant) -> Result<(), RunOutcome> {
        if self.cancel.is_cancelled() {
            return Err(RunOutcome::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(deadline_reached());
        }
        Ok(())
    }

    async fn wait_for_scope_change(&self) -> RunOutcome {
        loop {
            sleep(Duration::from_secs(1)).await;
            if let Err(error) = self.tools.validate_scope().await {
                return RunOutcome::Blocked(error.to_string());
            }
        }
    }
}

fn deadline_reached() -> RunOutcome {
    RunOutcome::Failed("turn exceeded its time limit".into())
}
