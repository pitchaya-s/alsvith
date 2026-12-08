use std::future::Future;

use anyhow::Result;
use futures_util::{FutureExt, StreamExt, future::BoxFuture, stream::FuturesUnordered};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{Call, Effect, Status, ToolResult};

use super::{PreparedCall, WindowOutcome, approval::Authorization};
use crate::runtime::{Run, RunOutcome, limits::ExecutionLimits};

struct Observed {
    id: Option<Uuid>,
    result: ToolResult,
}

struct ChildCompletion {
    index: usize,
    receipt: Observed,
    stop: Option<RunOutcome>,
}

struct SiblingWindow<'a> {
    run: Uuid,
    deadline: Instant,
    limit: usize,
    running: FuturesUnordered<BoxFuture<'a, ChildCompletion>>,
    receipts: Vec<Option<Observed>>,
    results: Vec<ToolResult>,
    pending_intents: usize,
    stop: Option<RunOutcome>,
}

impl SiblingWindow<'_> {
    async fn during<F: Future>(&mut self, work: F) -> F::Output {
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                Some(result) = self.running.next() => self.observe(result),
                outcome = &mut work => return outcome,
            }
        }
    }

    fn observe(&mut self, completion: ChildCompletion) {
        self.receipts[completion.index] = Some(completion.receipt);
        self.keep_stop(completion.stop);
    }

    fn keep_stop(&mut self, stop: Option<RunOutcome>) {
        if self.stop.is_none() || matches!(stop, Some(RunOutcome::NeedsReconciliation(_))) {
            self.stop = stop;
        }
    }

    fn add_result(&mut self, result: ToolResult) {
        self.receipts.push(Some(Observed { id: None, result }));
    }
}

impl Run<'_> {
    pub(super) async fn dispatch_siblings(
        &self,
        run: Uuid,
        calls: &[Call],
        limit: usize,
        deadline: Instant,
    ) -> Result<WindowOutcome> {
        let cancel = self.cancel.child_token();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let limits = ExecutionLimits {
            tools: self.tools,
            cancel: &cancel,
        };
        let mut window = SiblingWindow {
            run,
            deadline,
            limit,
            running: FuturesUnordered::new(),
            receipts: Vec::with_capacity(calls.len()),
            results: Vec::with_capacity(calls.len()),
            pending_intents: 0,
            stop: None,
        };
        match self.run_siblings(calls, &limits, &mut window).await {
            Ok(Some(stop)) => Ok(WindowOutcome::Stopped {
                consumed: window.results.len(),
                stop,
            }),
            Ok(None) => Ok(WindowOutcome::Continue(window.results)),
            Err(error) => {
                cancel.cancel();
                while window.running.next().await.is_some() {}
                if window.pending_intents != 0 {
                    // The journal has a gap. Recovery owns the unresolved intents.
                    return Ok(WindowOutcome::MissingReceipt(
                        RunOutcome::NeedsReconciliation(format!(
                            "could not settle the child agent window: {error:#}"
                        )),
                    ));
                }
                Err(error)
            }
        }
    }

    async fn run_siblings<'a>(
        &self,
        calls: &'a [Call],
        limits: &'a ExecutionLimits<'a>,
        window: &mut SiblingWindow<'a>,
    ) -> Result<Option<RunOutcome>> {
        let run = window.run;
        let deadline = window.deadline;
        for call in calls {
            self.flush_sibling_receipts(window).await?;
            while window.running.len() >= window.limit && window.stop.is_none() {
                if let Some(completion) = window.running.next().await {
                    window.observe(completion);
                }
                self.flush_sibling_receipts(window).await?;
            }
            let held = window
                .during(async {
                    Ok::<_, anyhow::Error>(
                        self.journal.pause_requested().await?
                            || self.journal.steering_pending(run).await?,
                    )
                })
                .await?;
            if held || window.stop.is_some() {
                break;
            }
            let (action, rule) = match window.during(self.prepare_call(call, deadline)).await {
                PreparedCall::Ready {
                    action: crate::PreparedTool::Action(action),
                    rule,
                } if action.plan().effect == Effect::AgentDelegation => (action, rule),
                PreparedCall::Ready { .. } => {
                    window.add_result(ToolResult::for_call(
                        call,
                        Status::Invalid,
                        "tool preparation did not authorize a child agent".into(),
                        None,
                    ));
                    continue;
                }
                PreparedCall::Receipt(result) => {
                    window.add_result(result);
                    continue;
                }
                PreparedCall::Stopped(reason) => {
                    window.keep_stop(Some(reason));
                    break;
                }
            };
            if window.stop.is_some() {
                break;
            }
            let id = Uuid::new_v4();
            let plan = action.plan().clone();
            let review = self.review_proposal(call, id, &plan, Some(action.as_ref()), rule);
            match window
                .during(self.authorize_call(run, call, review, deadline))
                .await?
            {
                Ok(Authorization::Granted) => {}
                Ok(Authorization::Rejected(result)) => {
                    window.add_result(result);
                    continue;
                }
                Err(reason) => {
                    window.keep_stop(Some(reason));
                    break;
                }
            }
            if window.during(self.journal.pause_requested()).await? {
                self.settle_siblings(window).await?;
                if window.stop.is_some() {
                    break;
                }
                if let Err(stop) = self.wait_for_resume(run, deadline).await? {
                    return Ok(Some(stop));
                }
            }
            if window.during(self.journal.steering_pending(run)).await? || window.stop.is_some() {
                break;
            }
            if let Err(reason) = window.during(limits.validate_scope(deadline)).await {
                window.keep_stop(Some(reason));
                break;
            }
            window
                .during(self.record_intent(run, id, call, plan, action.recovery_hint()))
                .await?;
            window.pending_intents += 1;
            let index = window.receipts.len();
            window.receipts.push(None);
            window.running.push(
                async move {
                    let (result, stop) = limits
                        .execute_action(action, id, Effect::AgentDelegation, deadline)
                        .await
                        .receipt(call, id);
                    ChildCompletion {
                        index,
                        receipt: Observed {
                            id: Some(id),
                            result,
                        },
                        stop,
                    }
                }
                .boxed(),
            );
        }
        self.settle_siblings(window).await?;
        Ok(window.stop.take())
    }

    async fn settle_siblings(&self, window: &mut SiblingWindow<'_>) -> Result<()> {
        self.flush_sibling_receipts(window).await?;
        while let Some(completion) = window.running.next().await {
            window.observe(completion);
            self.flush_sibling_receipts(window).await?;
        }
        Ok(())
    }

    async fn flush_sibling_receipts(&self, window: &mut SiblingWindow<'_>) -> Result<()> {
        // Only record parent receipts after the open review has been resolved.
        // The child journals remain visible while the parent waits for a decision.
        while let Some(observed) = window
            .receipts
            .get_mut(window.results.len())
            .and_then(Option::take)
        {
            let write = self.record_result(window.run, observed.id, observed.result);
            let receipt = window.during(write).await?;
            window.pending_intents -= usize::from(observed.id.is_some());
            window.results.push(receipt);
        }
        Ok(())
    }
}
