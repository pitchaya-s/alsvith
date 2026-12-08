use anyhow::{Context, Result};
use uuid::Uuid;

use crate::{Call, EventBody, Plan, Status, ToolResult};

use super::{Run, RunOutcome};

impl Run<'_> {
    pub(super) async fn record_intent(
        &self,
        run: Uuid,
        id: Uuid,
        call: &Call,
        plan: Plan,
        recovery_hint: Option<String>,
    ) -> Result<()> {
        self.commit(
            run,
            EventBody::ToolStarted {
                id,
                call_id: call.id.clone(),
                name: call.name.clone(),
                plan,
                recovery_hint,
            },
        )
        .await
        .with_context(|| format!("could not record execution intent for {} ({id})", call.name))
    }

    pub(in crate::runtime) async fn skip_calls(
        &self,
        run_id: Uuid,
        calls: &[Call],
        stop: &RunOutcome,
    ) -> Result<()> {
        for call in calls {
            self.record_result(run_id, None, skipped_result(call, stop))
                .await?;
        }
        Ok(())
    }

    pub(in crate::runtime) async fn skip_for_steering(
        &self,
        run_id: Uuid,
        calls: &[Call],
    ) -> Result<Vec<ToolResult>> {
        let mut results = Vec::with_capacity(calls.len());
        for call in calls {
            results.push(
                self.record_result(run_id, None, steered_result(call))
                    .await?,
            );
        }
        Ok(results)
    }

    pub(super) async fn record_result(
        &self,
        run_id: Uuid,
        id: Option<Uuid>,
        result: ToolResult,
    ) -> Result<ToolResult> {
        self.commit(
            run_id,
            EventBody::ToolFinished {
                id,
                result: result.clone(),
            },
        )
        .await
        .with_context(|| {
            format!(
                "could not record the result for tool call {}",
                result.call_id
            )
        })?;
        Ok(result)
    }
}

pub(super) fn skipped_result(call: &Call, stop: &RunOutcome) -> ToolResult {
    let (status, content) = match stop {
        RunOutcome::Cancelled => (Status::Failed, "the run was cancelled"),
        RunOutcome::Blocked(_) => (Status::Denied, "the run was blocked"),
        RunOutcome::NeedsReconciliation(_) => {
            (Status::Failed, "an earlier action requires reconciliation")
        }
        _ => (Status::Failed, "the run reached a limit or failed"),
    };
    ToolResult::for_call(
        call,
        status,
        format!("action skipped before execution because {content}"),
        None,
    )
}

pub(super) fn declined_result(call: &Call) -> ToolResult {
    ToolResult::for_call(
        call,
        Status::Denied,
        "user declined this action".into(),
        None,
    )
}

pub(super) fn steered_result(call: &Call) -> ToolResult {
    ToolResult::for_call(
        call,
        Status::Denied,
        "action skipped before execution because the user sent a correction".into(),
        None,
    )
}
