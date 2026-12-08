use anyhow::Result;
use futures_util::future::join_all;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Action, Call, Effect, PreparedTool, Rule, Status, ToolResult};

use super::{PreparedCall, Run, RunOutcome};

enum ReadSlot {
    Ready { id: Uuid, action: Box<dyn Action> },
    Receipt(ToolResult),
}

impl Run<'_> {
    pub(super) async fn dispatch_reads(
        &self,
        run: Uuid,
        calls: &[Call],
        deadline: Instant,
    ) -> Result<Result<Vec<ToolResult>, RunOutcome>> {
        let prepared = join_all(calls.iter().map(|call| self.prepare_call(call, deadline))).await;
        let mut slots = Vec::with_capacity(calls.len());
        let mut intents = Vec::with_capacity(calls.len());
        for (call, prepared) in calls.iter().zip(prepared) {
            let slot = match prepared {
                PreparedCall::Ready {
                    action: PreparedTool::Action(action),
                    rule: Rule::Allow,
                } if action.plan().effect == Effect::WorkspaceRead => {
                    let id = Uuid::new_v4();
                    intents.push((call, id, action.plan().clone()));
                    ReadSlot::Ready { id, action }
                }
                PreparedCall::Ready { .. } => ReadSlot::Receipt(ToolResult::for_call(
                    call,
                    Status::Invalid,
                    "tool preparation did not authorize a parallel workspace read".into(),
                    None,
                )),
                PreparedCall::Receipt(result) => ReadSlot::Receipt(result),
                PreparedCall::Stopped(stop) => {
                    self.skip_calls(run, calls, &stop).await?;
                    return Ok(Err(stop));
                }
            };
            slots.push(slot);
        }

        for (call, id, plan) in intents {
            self.record_intent(run, id, call, plan, None).await?;
        }
        let observed = join_all(calls.iter().zip(slots).map(|(call, slot)| async move {
            match slot {
                ReadSlot::Ready { id, action } => {
                    let (result, stop) = self
                        .limits()
                        .execute_action(action, id, Effect::WorkspaceRead, deadline)
                        .await
                        .receipt(call, id);
                    (Some(id), result, stop)
                }
                ReadSlot::Receipt(result) => (None, result, None),
            }
        }))
        .await;

        let mut results = Vec::with_capacity(calls.len());
        let mut stop = None;
        for (id, result, outcome) in observed {
            if stop.is_none() || matches!(outcome, Some(RunOutcome::NeedsReconciliation(_))) {
                stop = outcome;
            }
            results.push(self.record_result(run, id, result).await?);
        }
        Ok(match stop {
            Some(stop) => Err(stop),
            None => Ok(results),
        })
    }
}
