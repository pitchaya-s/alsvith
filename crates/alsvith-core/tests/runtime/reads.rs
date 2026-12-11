use std::{sync::Arc, time::Duration};

use super::*;

#[derive(Default)]
struct ReadGate {
    waiting: Notify,
    release: Notify,
    completed: Mutex<Vec<String>>,
}

struct ReadTools {
    gate: Arc<ReadGate>,
    cancel_group: Option<CancellationToken>,
}

#[async_trait]
impl Tools for ReadTools {
    fn specifications(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    fn rule(&self, _: &str) -> Rule {
        Rule::Allow
    }

    fn concurrency(&self, name: &str) -> ToolConcurrency {
        use alsvith_core::ToolConcurrency::{Sequential, WorkspaceReads};
        if name == "files_read" {
            WorkspaceReads
        } else {
            Sequential
        }
    }

    async fn prepare(&self, call: &Call) -> Result<PreparedTool> {
        assert_eq!(call.name, "files_read", "later write must be skipped");
        Ok(PreparedTool::Action(Box::new(ReadAction {
            id: call.id.clone(),
            plan: Plan {
                effect: Effect::WorkspaceRead,
                target: call.id.clone(),
                preview: "Read fixture".into(),
            },
            gate: self.gate.clone(),
            cancel_group: self.cancel_group.clone(),
        })))
    }
}

struct ReadAction {
    id: String,
    plan: Plan,
    gate: Arc<ReadGate>,
    cancel_group: Option<CancellationToken>,
}

#[async_trait]
impl Action for ReadAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        if self.id == "first" {
            self.gate.waiting.notify_one();
            tokio::select! {
                _ = self.gate.release.notified() => {},
                _ = cancel.cancelled() => return ActionResult::Rejected("read cancelled".into()),
            }
        } else {
            self.gate.waiting.notified().await;
        }
        self.gate.completed.lock().unwrap().push(self.id.clone());
        if self.id == "second" {
            if let Some(cancel) = &self.cancel_group {
                cancel.cancel();
            } else {
                self.gate.release.notify_one();
            }
        }
        ActionResult::Completed {
            content: format!("read {}", self.id),
            source: self.id,
            images: Vec::new(),
        }
    }
}

fn read_group(cancel: bool) -> Completion {
    let mut calls: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|id| Call {
            name: "files_read".into(),
            ..call(id)
        })
        .collect();
    if cancel {
        calls.push(call("later_write"));
    }
    Completion {
        calls,
        ..Completion::default()
    }
}

#[tokio::test]
async fn sibling_reads_finish_in_reverse_order_and_commit_in_call_order() -> Result<()> {
    let case = Case::new(vec![read_group(false), Completion::default()]);
    let tools = ReadTools {
        gate: Arc::new(ReadGate::default()),
        cancel_group: None,
    };
    let mut run = case.run(&ReviewAs(Decision::Unavailable));
    run.tools = &tools;
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        run.execute(vec![], "Read two notes"),
    )
    .await??;
    assert_eq!(outcome, RunOutcome::Completed(String::new()));
    assert_eq!(*tools.gate.completed.lock().unwrap(), ["second", "first"]);
    let events = case.registry.journal.0.lock().unwrap();
    let ordered = receipts(&events);
    assert_eq!(
        ordered.iter().map(|(_, id, _)| *id).collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(
        ordered
            .iter()
            .all(|(id, _, status)| id.is_some() && *status == Status::Completed)
    );
    Ok(())
}

#[tokio::test]
async fn cancellation_during_parallel_reads_settles_the_window_and_skips_the_write() -> Result<()> {
    let case = Case::new(vec![read_group(true)]);
    let tools = ReadTools {
        gate: Arc::new(ReadGate::default()),
        cancel_group: Some(case.cancel.clone()),
    };
    let mut run = case.run(&ReviewAs(Decision::Unavailable));
    run.tools = &tools;
    let outcome = tokio::time::timeout(
        Duration::from_secs(2),
        run.execute(vec![], "Read notes and draft"),
    )
    .await??;
    assert_eq!(outcome, RunOutcome::Cancelled);
    let events = case.registry.journal.0.lock().unwrap();
    let ordered = receipts(&events);
    assert_eq!(ordered.len(), 3);
    assert!(ordered[0].0.is_some() && ordered[1].0.is_some());
    assert_eq!((ordered[0].1, ordered[0].2), ("first", Status::Failed));
    assert_eq!((ordered[1].1, ordered[1].2), ("second", Status::Completed));
    assert_eq!(ordered[2], (None, "later_write", Status::Failed));
    assert_eq!(case.history_lengths(), [1]);
    Ok(())
}
