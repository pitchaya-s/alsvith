use std::{
    future::{Future, poll_fn},
    time::Duration,
};

use tokio::time::{Instant, timeout};
use uuid::Uuid;

use crate::runtime::limits::ExecutionLimits;
use crate::{Action, ActionContext, ActionResult, Call, Effect, Status, ToolResult};

use super::{RunOutcome, journal::skipped_result};

const ACTION_CLEANUP_GRACE: Duration = Duration::from_secs(5);

pub(super) enum ActionAttempt {
    Unstarted(RunOutcome),
    Finished(ActionResult, Option<RunOutcome>),
}

impl ActionAttempt {
    pub(super) fn receipt(self, call: &Call, id: Uuid) -> (ToolResult, Option<RunOutcome>) {
        match self {
            Self::Unstarted(stop) => (skipped_result(call, &stop), Some(stop)),
            Self::Finished(outcome, stop) => {
                let result = ToolResult::from_action(call, outcome);
                let stop = if result.status == Status::Uncertain {
                    Some(RunOutcome::NeedsReconciliation(format!(
                        "{id}: {}",
                        result.content
                    )))
                } else {
                    stop
                };
                (result, stop)
            }
        }
    }
}

impl ExecutionLimits<'_> {
    pub(super) async fn execute_action(
        &self,
        action: Box<dyn Action>,
        effect_id: Uuid,
        effect: Effect,
        deadline: Instant,
    ) -> ActionAttempt {
        // Scope can change while the journal is committing execution intent.
        if let Err(stop) = self.validate_scope(deadline).await {
            return ActionAttempt::Unstarted(stop);
        }
        let action_cancel = self.cancel.child_token();
        let context = ActionContext {
            effect_id,
            cancel: action_cancel.clone(),
        };
        let task = action.execute(context);
        tokio::pin!(task);
        let mut dispatched = false;
        let dispatch = poll_fn(|cx| {
            dispatched = true;
            task.as_mut().poll(cx)
        });
        let stop = match self.while_running(deadline, dispatch).await {
            Ok(result) => return ActionAttempt::Finished(result, None),
            Err(stop) if !dispatched => return ActionAttempt::Unstarted(stop),
            Err(stop) => stop,
        };

        // Only poll for cleanup once the adapter has actually started.
        action_cancel.cancel();
        let result = match timeout(ACTION_CLEANUP_GRACE, &mut task).await {
            Ok(result) => result,
            Err(_) if effect.requires_reconciliation() => ActionResult::Uncertain(
                "execution cleanup did not finish before its deadline".into(),
            ),
            Err(_) => ActionResult::Rejected("execution cancelled".into()),
        };
        ActionAttempt::Finished(result, Some(stop))
    }
}
