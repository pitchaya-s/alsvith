mod action;
mod approval;
mod journal;
mod question;
mod reads;
mod siblings;

use anyhow::Result;
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Call, PreparedTool, Rule, Status, ToolConcurrency, ToolResult};

use super::{Run, RunOutcome, discovery::ToolOffer};

use approval::Authorization;
use journal::steered_result;

enum PreparedCall {
    Ready { action: PreparedTool, rule: Rule },
    Receipt(ToolResult),
    Stopped(RunOutcome),
}

enum CallOutcome {
    Continue(ToolResult),
    BeforeReceipt(RunOutcome),
    AfterReceipt(RunOutcome),
    MissingReceipt(RunOutcome),
}

enum WindowOutcome {
    Continue(Vec<ToolResult>),
    Stopped { consumed: usize, stop: RunOutcome },
    MissingReceipt(RunOutcome),
}

enum ParallelWindow<'a> {
    Reads(&'a [Call]),
    Siblings { calls: &'a [Call], limit: usize },
}

impl Run<'_> {
    pub(super) async fn dispatch_group(
        &self,
        run: Uuid,
        calls: &[Call],
        offered: &ToolOffer<'_>,
        deadline: Instant,
        operator_input: bool,
    ) -> Result<Result<Vec<ToolResult>, RunOutcome>> {
        let mut results = Vec::with_capacity(calls.len());
        let mut remaining = calls;
        while let Some(call) = remaining.first() {
            if let Err(stop) = self.wait_for_resume(run, deadline).await? {
                self.skip_calls(run, remaining, &stop).await?;
                return Ok(Err(stop));
            }
            if self.journal.steering_pending(run).await? {
                results.extend(self.skip_for_steering(run, remaining).await?);
                break;
            }
            if offered.withheld(&call.name) {
                let result = ToolResult::for_call(
                    call,
                    Status::Denied,
                    "This tool is absent from the current model request. Use an offered tool or search for an MCP tool with tool_search.".into(),
                    None,
                );
                results.push(self.record_result(run, None, result).await?);
                remaining = &remaining[1..];
                continue;
            }
            let (stop, unstarted) = if let Some(window) = self.parallel_window(remaining, offered) {
                match self.dispatch_window(run, window, deadline).await? {
                    WindowOutcome::Continue(observed) => {
                        remaining = &remaining[observed.len()..];
                        results.extend(observed);
                        continue;
                    }
                    WindowOutcome::Stopped { consumed, stop } => (stop, &remaining[consumed..]),
                    WindowOutcome::MissingReceipt(stop) => return Ok(Err(stop)),
                }
            } else {
                match self
                    .dispatch_call(run, call, deadline, operator_input)
                    .await?
                {
                    CallOutcome::Continue(result) => {
                        results.push(result);
                        remaining = &remaining[1..];
                        continue;
                    }
                    CallOutcome::BeforeReceipt(stop) => (stop, remaining),
                    CallOutcome::AfterReceipt(stop) => (stop, &remaining[1..]),
                    // Replay expects receipts in call order. Leave the group open at the gap.
                    CallOutcome::MissingReceipt(stop) => return Ok(Err(stop)),
                }
            };
            if let Err(error) = self.skip_calls(run, unstarted, &stop).await {
                if let RunOutcome::NeedsReconciliation(detail) = stop {
                    return Ok(Err(RunOutcome::NeedsReconciliation(format!(
                        "{detail}. Could not record the skipped calls: {error:#}"
                    ))));
                }
                return Err(error);
            }
            return Ok(Err(stop));
        }
        Ok(Ok(results))
    }

    fn parallel_window<'a>(
        &self,
        calls: &'a [Call],
        offered: &ToolOffer<'_>,
    ) -> Option<ParallelWindow<'a>> {
        let first = calls.first()?;
        match self.tools.concurrency(&first.name) {
            ToolConcurrency::WorkspaceReads => {
                let count = calls
                    .iter()
                    .take(self.budget.parallel_workspace_reads as usize)
                    .take_while(|call| {
                        self.tools.concurrency(&call.name) == ToolConcurrency::WorkspaceReads
                            && self.tools.rule_for_call(call) == Rule::Allow
                            && !offered.withheld(&call.name)
                    })
                    .count();
                (count > 1).then_some(ParallelWindow::Reads(&calls[..count]))
            }
            ToolConcurrency::AgentDelegations { limit } if limit > 1 => {
                let count = calls
                    .iter()
                    .take_while(|call| call.name == first.name)
                    .count();
                (count > 1).then_some(ParallelWindow::Siblings {
                    calls: &calls[..count],
                    limit,
                })
            }
            _ => None,
        }
    }

    async fn dispatch_window(
        &self,
        run: Uuid,
        window: ParallelWindow<'_>,
        deadline: Instant,
    ) -> Result<WindowOutcome> {
        match window {
            ParallelWindow::Reads(calls) => {
                Ok(match self.dispatch_reads(run, calls, deadline).await? {
                    Ok(receipts) => WindowOutcome::Continue(receipts),
                    Err(stop) => WindowOutcome::Stopped {
                        consumed: calls.len(),
                        stop,
                    },
                })
            }
            ParallelWindow::Siblings { calls, limit } => {
                self.dispatch_siblings(run, calls, limit, deadline).await
            }
        }
    }

    async fn prepare_call(&self, call: &Call, deadline: Instant) -> PreparedCall {
        if let Err(stop) = self.limits().validate_scope(deadline).await {
            return PreparedCall::Stopped(stop);
        }
        let rule = self.tools.rule_for_call(call);
        if rule == Rule::Deny {
            let reason = if self.tools.rule(&call.name) == Rule::Deny {
                // Name what can be called, so a model that guessed a name can correct itself.
                let offered: Vec<String> = self
                    .tools
                    .specifications()
                    .into_iter()
                    .map(|tool| tool.name)
                    .collect();
                if offered.is_empty() {
                    "no tools are available in this session".to_owned()
                } else {
                    format!(
                        "{:?} is not available in this session. Available tools: {}",
                        call.name,
                        offered.join(", ")
                    )
                }
            } else {
                "tool arguments are denied by policy".to_owned()
            };
            return PreparedCall::Receipt(ToolResult::for_call(call, Status::Denied, reason, None));
        }
        match self
            .limits()
            .while_running(deadline, self.tools.prepare(call))
            .await
        {
            Ok(Ok(action))
                if self
                    .planning
                    .is_some_and(|plan| !plan.allows(action.effect())) =>
            {
                PreparedCall::Receipt(ToolResult::for_call(
                    call,
                    Status::Denied,
                    "tool effect is unavailable during planning".into(),
                    None,
                ))
            }
            Ok(Ok(PreparedTool::Question(form))) => match form.validate() {
                Ok(()) => PreparedCall::Ready {
                    action: PreparedTool::Question(form),
                    rule,
                },
                Err(error) => PreparedCall::Receipt(ToolResult::for_call(
                    call,
                    Status::Invalid,
                    format!("{error:#}"),
                    None,
                )),
            },
            Ok(Ok(action)) => PreparedCall::Ready { action, rule },
            Ok(Err(error)) => PreparedCall::Receipt(ToolResult::for_call(
                call,
                Status::Invalid,
                error.to_string(),
                None,
            )),
            Err(stop) => PreparedCall::Stopped(stop),
        }
    }

    async fn dispatch_call(
        &self,
        run: Uuid,
        call: &Call,
        deadline: Instant,
        operator_input: bool,
    ) -> Result<CallOutcome> {
        let (action, rule) = match self.prepare_call(call, deadline).await {
            PreparedCall::Ready { action, rule } => (action, rule),
            PreparedCall::Receipt(result) => {
                return self
                    .record_result(run, None, result)
                    .await
                    .map(CallOutcome::Continue);
            }
            PreparedCall::Stopped(stop) => return Ok(CallOutcome::BeforeReceipt(stop)),
        };
        if !operator_input && matches!(action, PreparedTool::Question(_)) {
            let result = ToolResult::for_call(
                call,
                Status::Denied,
                "operator input is unavailable for this run".into(),
                None,
            );
            return self
                .record_result(run, None, result)
                .await
                .map(CallOutcome::Continue);
        }
        let id = Uuid::new_v4();
        let plan = action.plan();
        let effect = plan.effect;
        let offered = match &action {
            PreparedTool::Action(action) => Some(action.as_ref()),
            PreparedTool::Question(_) => None,
        };
        let review = self.review_proposal(call, id, &plan, offered, rule);
        match self.authorize_call(run, call, review, deadline).await? {
            Ok(Authorization::Granted) => {}
            Ok(Authorization::Rejected(result)) => {
                return self
                    .record_result(run, None, result)
                    .await
                    .map(CallOutcome::Continue);
            }
            Err(stop) => return Ok(CallOutcome::BeforeReceipt(stop)),
        }
        if let Err(stop) = self.limits().validate_scope(deadline).await {
            return Ok(CallOutcome::BeforeReceipt(stop));
        }
        if let Err(stop) = self.wait_for_resume(run, deadline).await? {
            return Ok(CallOutcome::BeforeReceipt(stop));
        }
        if self.journal.steering_pending(run).await? {
            return self
                .record_result(run, None, steered_result(call))
                .await
                .map(CallOutcome::Continue);
        }
        let action = match action {
            PreparedTool::Action(action) => action,
            PreparedTool::Question(form) => {
                return self.dispatch_question(run, call, id, form, deadline).await;
            }
        };
        self.record_intent(run, id, call, plan, action.recovery_hint())
            .await?;
        let (result, stop) = self
            .limits()
            .execute_action(action, id, effect, deadline)
            .await
            .receipt(call, id);
        let can_leave_pending_effect =
            effect.requires_reconciliation() || result.status == Status::Uncertain;
        match self.record_result(run, Some(id), result).await {
            Ok(result) => Ok(match stop {
                Some(stop) => CallOutcome::AfterReceipt(stop),
                None => CallOutcome::Continue(result),
            }),
            Err(error) if can_leave_pending_effect => Ok(CallOutcome::MissingReceipt(
                RunOutcome::NeedsReconciliation(format!(
                    "{id}: could not record the outcome for {}: {error:#}",
                    call.name
                )),
            )),
            Err(error) => Err(error),
        }
    }
}
