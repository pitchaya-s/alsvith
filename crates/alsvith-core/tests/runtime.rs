#[path = "runtime/inference.rs"]
mod inference;
#[path = "runtime/reads.rs"]
mod reads;

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use alsvith_core::*;
use anyhow::Result;
use async_trait::async_trait;
use serde_json::json;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Script {
    responses: Mutex<VecDeque<Completion>>,
    histories: Mutex<Vec<Vec<Message>>>,
}

#[async_trait]
impl Model for Script {
    fn label(&self) -> &str {
        "fixture"
    }

    async fn generate(
        &self,
        request: Inference<'_>,
        mut emit: ModelSink<'_>,
        _: CancellationToken,
    ) -> Result<ModelReply> {
        self.histories
            .lock()
            .unwrap()
            .push(request.history.to_vec());
        let response = self
            .responses
            .lock()
            .unwrap()
            .pop_front()
            .expect("script exhausted");
        emit(ModelDelta::Text(&response.text));
        Ok(ModelReply {
            completion: response,
            ..ModelReply::default()
        })
    }
}

#[derive(Default)]
struct Log(Mutex<Vec<Event>>);

impl Log {
    fn append_pair(&self, first: &Event, second: &Event) -> [i64; 2] {
        let mut events = self.0.lock().unwrap();
        let sequence = events.len() as i64 + 1;
        events.extend([first.clone(), second.clone()]);
        [sequence, sequence + 1]
    }
}

#[async_trait]
impl Journal for Log {
    async fn append(&self, event: &Event) -> Result<i64> {
        let mut events = self.0.lock().unwrap();
        events.push(event.clone());
        Ok(events.len() as i64)
    }

    async fn append_run_start(&self, start: &Event, input: &Event) -> Result<[i64; 2]> {
        Ok(self.append_pair(start, input))
    }

    async fn append_answer(
        &self,
        reply: &Event,
        finished: &Event,
        _: bool,
    ) -> Result<AnswerCommit> {
        Ok(AnswerCommit::Completed(self.append_pair(reply, finished)))
    }
}

struct Registry {
    ran: Arc<AtomicBool>,
    journal: Arc<Log>,
    permit: Rule,
    changed: Arc<AtomicBool>,
    prepared: AtomicUsize,
    waiting_for_scope: Option<Arc<Notify>>,
    waiting_for_effect: Option<Arc<Notify>>,
}

#[async_trait]
impl Tools for Registry {
    fn specifications(&self) -> Vec<ToolSpec> {
        Vec::new()
    }
    fn rule(&self, _: &str) -> Rule {
        self.permit
    }
    async fn validate_scope(&self) -> Result<()> {
        if let Some(waiting) = &self.waiting_for_scope {
            waiting.notify_one();
            std::future::pending::<()>().await;
        }
        anyhow::ensure!(!self.changed.load(Ordering::SeqCst), "scope was revoked");
        Ok(())
    }
    async fn prepare(&self, _: &Call) -> Result<PreparedTool> {
        self.prepared.fetch_add(1, Ordering::SeqCst);
        Ok(PreparedTool::Action(Box::new(Edit {
            ran: self.ran.clone(),
            journal: self.journal.clone(),
            waiting_for_effect: self.waiting_for_effect.clone(),
            plan: Plan {
                effect: Effect::WorkspaceEdit,
                target: "note.txt".into(),
                preview: "reviewed diff".into(),
            },
        })))
    }
}

struct Edit {
    plan: Plan,
    ran: Arc<AtomicBool>,
    journal: Arc<Log>,
    waiting_for_effect: Option<Arc<Notify>>,
}

#[async_trait]
impl Action for Edit {
    fn plan(&self) -> &Plan {
        &self.plan
    }
    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        assert!(
            self.journal
                .0
                .lock()
                .unwrap()
                .iter()
                .any(|event| matches!(event.body, EventBody::ToolStarted { .. }))
        );
        self.ran.store(true, Ordering::SeqCst);
        if let Some(waiting) = &self.waiting_for_effect {
            waiting.notify_one();
            cancel.cancelled().await;
            return ActionResult::Uncertain("effect outcome is unknown".into());
        }
        ActionResult::Completed {
            content: "test completed".into(),
            source: "note.txt".into(),
        }
    }
}

struct ReviewAs(Decision);

#[async_trait]
impl Reviewer for ReviewAs {
    async fn review(&self, _: Review) -> Decision {
        self.0
    }
}

fn completion() -> Completion {
    Completion {
        calls: vec![call("provider-call")],
        ..Completion::default()
    }
}

#[tokio::test]
async fn planning_blocks_an_edit_even_when_the_registry_allows_it() -> Result<()> {
    let mut case = Case::new(vec![
        completion(),
        Completion {
            text: "A plan".into(),
            ..Completion::default()
        },
    ]);
    case.registry.permit = Rule::Allow;
    let reviewer = ReviewAs(Decision::Approve);
    let mut run = case.run(&reviewer);
    run.planning = Some(Planning::default());
    let outcome = run.execute(Vec::new(), "Plan an edit".into()).await?;
    assert_eq!(outcome, RunOutcome::Completed("A plan".into()));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    assert!(!case.registry.ran.load(Ordering::SeqCst));
    let journal = case.registry.journal.0.lock().unwrap();
    assert!(journal.iter().any(|event| matches!(
        &event.body,
        EventBody::ToolFinished { id: None, result } if result.status == Status::Denied
    )));
    Ok(())
}

fn call(id: &str) -> Call {
    Call {
        id: id.into(),
        name: "edit".into(),
        arguments: json!({}),
        continuation: None,
    }
}

fn tool_group() -> Completion {
    Completion {
        calls: vec![call("first"), call("second"), call("third")],
        ..Completion::default()
    }
}

struct Case {
    script: Script,
    registry: Registry,
    cancel: CancellationToken,
}

impl Case {
    fn new(responses: Vec<Completion>) -> Self {
        Self {
            script: Script {
                responses: Mutex::new(responses.into()),
                histories: Mutex::default(),
            },
            registry: Registry {
                ran: Arc::new(AtomicBool::new(false)),
                journal: Arc::new(Log::default()),
                permit: Rule::Allow,
                changed: Arc::new(AtomicBool::new(false)),
                prepared: AtomicUsize::new(0),
                waiting_for_scope: None,
                waiting_for_effect: None,
            },
            cancel: CancellationToken::new(),
        }
    }

    fn run<'a>(&'a self, reviewer: &'a dyn Reviewer) -> Run<'a> {
        Run {
            session_id: Uuid::new_v4(),
            model: &self.script,
            tools: &self.registry,
            reviewer,
            journal: self.registry.journal.as_ref(),
            emit: Arc::new(|_| {}),
            cancel: self.cancel.clone(),
            instructions: "test",
            budget: Budget::default(),
            planning: None,
            effort: Default::default(),
            context_window: 8192,
            tool_result_context: ToolResultContext::default(),
            recovery_key: None,
        }
    }

    fn history_lengths(&self) -> Vec<usize> {
        self.script
            .histories
            .lock()
            .unwrap()
            .iter()
            .map(Vec::len)
            .collect()
    }
}

#[tokio::test]
async fn mutating_effect_requires_review_under_ask() {
    let mut case = Case::new(vec![completion()]);
    case.registry.permit = Rule::Ask;
    let run = case.run(&ReviewAs(Decision::Unavailable));
    let outcome = run.execute(vec![], "edit the note".into()).await.unwrap();
    assert!(matches!(outcome, RunOutcome::Blocked(_)));
    assert!(!case.registry.ran.load(Ordering::SeqCst));
    let events = case.registry.journal.0.lock().unwrap();
    assert!(
        events
            .iter()
            .any(|e| matches!(e.body, EventBody::ApprovalRequired { .. }))
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e.body, EventBody::ToolStarted { .. }))
    );
}

#[tokio::test]
async fn accepted_group_reaches_the_model_with_every_committed_result_in_order() {
    let case = Case::new(vec![
        tool_group(),
        Completion {
            text: "saved".into(),
            ..Completion::default()
        },
    ]);
    let outcome = case
        .run(&ReviewAs(Decision::Approve))
        .execute(vec![], "save the note".into())
        .await
        .unwrap();
    assert_eq!(outcome, RunOutcome::Completed("saved".into()));
    assert!(case.registry.ran.load(Ordering::SeqCst));
    assert_eq!(case.history_lengths(), [1, 5]);
    let histories = case.script.histories.lock().unwrap();
    assert!(matches!(
        &histories[1][..],
        [
            Message::User { .. },
            Message::Assistant { response },
            Message::Tool { result: first },
            Message::Tool { result: second },
            Message::Tool { result: third }
        ] if response.calls.len() == 3
            && first.call_id == "first" && first.status == Status::Completed
            && second.call_id == "second" && second.status == Status::Completed
            && third.call_id == "third" && third.status == Status::Completed
    ));
}

struct RevokingReview<'a>(&'a Registry);

#[async_trait]
impl Reviewer for RevokingReview<'_> {
    async fn review(&self, _: Review) -> Decision {
        self.0.changed.store(true, Ordering::SeqCst);
        Decision::Approve
    }
}

#[tokio::test]
async fn a_scope_change_during_review_prevents_execution() {
    let mut case = Case::new(vec![completion()]);
    case.registry.permit = Rule::Ask;
    let reviewer = RevokingReview(&case.registry);
    let outcome = case
        .run(&reviewer)
        .execute(vec![], "save the note".into())
        .await
        .unwrap();
    assert_eq!(outcome, RunOutcome::Blocked("scope was revoked".into()));
    assert!(!case.registry.ran.load(Ordering::SeqCst));
}

struct WaitingReview(Notify);

#[async_trait]
impl Reviewer for WaitingReview {
    async fn review(&self, _: Review) -> Decision {
        self.0.notify_one();
        std::future::pending().await
    }
}

#[tokio::test]
async fn cancellation_interrupts_an_outstanding_approval() {
    let mut case = Case::new(vec![tool_group()]);
    case.registry.permit = Rule::Ask;
    let review = WaitingReview(Notify::new());
    let run = case.run(&review);
    let (outcome, _) = tokio::join!(run.execute(vec![], "edit".into()), async {
        review.0.notified().await;
        case.cancel.cancel();
    },);
    assert_eq!(outcome.unwrap(), RunOutcome::Cancelled);
    assert!(!case.registry.ran.load(Ordering::SeqCst));
    let events = case.registry.journal.0.lock().unwrap();
    let approval = events
        .iter()
        .find_map(|event| match &event.body {
            EventBody::ApprovalRequired { review } => Some(review.id),
            _ => None,
        })
        .unwrap();
    assert!(events.iter().any(|event| matches!(event.body,
        EventBody::ApprovalResolved { id, approved: false } if id == approval
    )));
    assert_eq!(
        receipts(&events),
        [
            (None, "first", Status::Failed),
            (None, "second", Status::Failed),
            (None, "third", Status::Failed),
        ]
    );
}

#[tokio::test]
async fn context_budget_removes_whole_earlier_turns() {
    let case = Case::new(vec![Completion {
        text: "answer".into(),
        ..Completion::default()
    }]);
    let mut run = case.run(&ReviewAs(Decision::Unavailable));
    run.context_window = 4096;
    let history = vec![
        Message::User {
            text: "earlier ".repeat(2000),
        },
        Message::Assistant {
            response: Completion {
                text: "earlier answer".into(),
                ..Completion::default()
            },
        },
    ];
    assert!(matches!(
        run.execute(history, "next question".into()).await.unwrap(),
        RunOutcome::Completed(_)
    ));
    assert_eq!(case.history_lengths(), [1]);
    assert!(
        case.registry
            .journal
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|e| matches!(
                e.body,
                EventBody::ContextCompacted {
                    omitted_messages: 2
                }
            ))
    );
}

fn receipts(events: &[Event]) -> Vec<(Option<Uuid>, &str, Status)> {
    events
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::ToolFinished { id, result } => {
                Some((*id, result.call_id.as_str(), result.status))
            }
            _ => None,
        })
        .collect()
}

fn execution_intent(events: &[Event]) -> Uuid {
    events
        .iter()
        .find_map(|event| match event.body {
            EventBody::ToolStarted { id, .. } => Some(id),
            _ => None,
        })
        .expect("missing execution intent")
}

#[tokio::test]
async fn cancellation_between_calls_keeps_the_receipt_and_settles_the_rest_in_order() {
    let case = Case::new(vec![tool_group()]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    let cancel = case.cancel.clone();
    run.emit = Arc::new(move |event| {
        if matches!(event.body, EventBody::ToolFinished { id: Some(_), .. }) {
            cancel.cancel();
        }
    });
    assert_eq!(
        run.execute(vec![], "edit".into()).await.unwrap(),
        RunOutcome::Cancelled
    );
    assert_eq!(case.history_lengths(), [1]);
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    let events = case.registry.journal.0.lock().unwrap();
    assert_eq!(
        receipts(&events),
        [
            (Some(execution_intent(&events)), "first", Status::Completed),
            (None, "second", Status::Failed),
            (None, "third", Status::Failed),
        ]
    );
    assert!(matches!(
        events.last().unwrap().body,
        EventBody::RunFinished { .. }
    ));
}

#[tokio::test]
async fn a_group_over_budget_is_settled_without_preparing_any_action() {
    let case = Case::new(vec![tool_group()]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.budget.tool_calls = 2;
    assert!(matches!(
        run.execute(vec![], "edit".into()).await.unwrap(),
        RunOutcome::Failed(_)
    ));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 0);
    assert_eq!(
        receipts(&case.registry.journal.0.lock().unwrap()),
        [
            (None, "first", Status::Failed),
            (None, "second", Status::Failed),
            (None, "third", Status::Failed),
        ]
    );
}

#[tokio::test]
async fn cancellation_during_an_effect_preserves_uncertainty_and_skips_siblings() {
    let waiting = Arc::new(Notify::new());
    let mut case = Case::new(vec![tool_group()]);
    case.registry.waiting_for_effect = Some(waiting.clone());
    let run = case.run(&ReviewAs(Decision::Approve));
    let (outcome, _) = tokio::join!(run.execute(vec![], "edit".into()), async {
        waiting.notified().await;
        case.cancel.cancel();
    });
    let events = case.registry.journal.0.lock().unwrap();
    let intent = execution_intent(&events);
    assert_eq!(
        outcome.unwrap(),
        RunOutcome::NeedsReconciliation(format!("{intent}: effect outcome is unknown"))
    );
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    assert_eq!(
        receipts(&events),
        [
            (Some(intent), "first", Status::Uncertain),
            (None, "second", Status::Failed),
            (None, "third", Status::Failed),
        ]
    );
}

struct FailingJournal<'a> {
    log: &'a Log,
    reject: fn(&EventBody) -> bool,
}

#[async_trait]
impl Journal for FailingJournal<'_> {
    async fn append(&self, event: &Event) -> Result<i64> {
        anyhow::ensure!(!(self.reject)(&event.body), "fixture journal failure");
        self.log.append(event).await
    }

    async fn append_run_start(&self, start: &Event, input: &Event) -> Result<[i64; 2]> {
        anyhow::ensure!(
            !(self.reject)(&start.body) && !(self.reject)(&input.body),
            "fixture journal failure"
        );
        self.log.append_run_start(start, input).await
    }

    async fn append_answer(
        &self,
        reply: &Event,
        finished: &Event,
        steering: bool,
    ) -> Result<AnswerCommit> {
        anyhow::ensure!(
            !(self.reject)(&reply.body) && !(self.reject)(&finished.body),
            "fixture journal failure"
        );
        self.log.append_answer(reply, finished, steering).await
    }
}

#[tokio::test]
async fn an_intent_write_failure_prevents_dispatch() {
    let case = Case::new(vec![tool_group()]);
    let journal = FailingJournal {
        log: &case.registry.journal,
        reject: |body| matches!(body, EventBody::ToolStarted { .. }),
    };
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.journal = &journal;
    let error = run.execute(vec![], "edit".into()).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("could not record execution intent")
    );
    assert!(!case.registry.ran.load(Ordering::SeqCst));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_receipt_write_failure_fences_the_group_and_reports_the_effect_id() {
    let case = Case::new(vec![tool_group()]);
    let journal = FailingJournal {
        log: &case.registry.journal,
        reject: |body| matches!(body, EventBody::ToolFinished { id: Some(_), .. }),
    };
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.journal = &journal;
    let outcome = run.execute(vec![], "edit".into()).await.unwrap();
    assert!(case.registry.ran.load(Ordering::SeqCst));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    let events = case.registry.journal.0.lock().unwrap();
    let intent = execution_intent(&events);
    assert!(receipts(&events).is_empty());
    assert!(matches!(&outcome, RunOutcome::NeedsReconciliation(detail)
        if detail.contains(&intent.to_string()) && detail.contains("fixture journal failure")
    ));
    assert!(
        matches!(&events.last().unwrap().body, EventBody::RunFinished { outcome: kind, detail, .. }
            if kind == outcome.kind() && detail.as_deref() == outcome.detail()
        )
    );
}

#[tokio::test]
async fn a_terminal_write_failure_still_reports_the_unrecorded_effect_id() {
    let case = Case::new(vec![tool_group()]);
    let journal = FailingJournal {
        log: &case.registry.journal,
        reject: |body| {
            matches!(
                body,
                EventBody::ToolFinished { id: Some(_), .. } | EventBody::RunFinished { .. }
            )
        },
    };
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.journal = &journal;
    let error = run.execute(vec![], "edit".into()).await.unwrap_err();
    let events = case.registry.journal.0.lock().unwrap();
    let intent = execution_intent(&events);
    assert!(error.to_string().contains(&intent.to_string()));
    assert!(error.to_string().contains("needs_reconciliation"));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    assert!(receipts(&events).is_empty());
}

#[tokio::test]
async fn a_scope_change_at_inference_start_keeps_context_local() {
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    let changed = case.registry.changed.clone();
    run.emit = Arc::new(move |event| {
        if matches!(event.body, EventBody::ModelStarted { .. }) {
            changed.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(
        run.execute(vec![], "private prompt".into()).await.unwrap(),
        RunOutcome::Blocked("scope was revoked".into())
    );
    assert!(case.history_lengths().is_empty());
}

#[tokio::test]
async fn a_scope_change_after_recording_intent_settles_it_without_dispatch() {
    let case = Case::new(vec![tool_group()]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    let changed = case.registry.changed.clone();
    run.emit = Arc::new(move |event| {
        if matches!(event.body, EventBody::ToolStarted { .. }) {
            changed.store(true, Ordering::SeqCst);
        }
    });
    assert_eq!(
        run.execute(vec![], "edit".into()).await.unwrap(),
        RunOutcome::Blocked("scope was revoked".into())
    );
    assert!(!case.registry.ran.load(Ordering::SeqCst));
    assert_eq!(case.registry.prepared.load(Ordering::SeqCst), 1);
    let events = case.registry.journal.0.lock().unwrap();
    assert_eq!(
        receipts(&events),
        [
            (Some(execution_intent(&events)), "first", Status::Denied),
            (None, "second", Status::Denied),
            (None, "third", Status::Denied),
        ]
    );
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_scope_validation() {
    let waiting = Arc::new(Notify::new());
    let mut case = Case::new(vec![]);
    case.registry.waiting_for_scope = Some(waiting.clone());
    let run = case.run(&ReviewAs(Decision::Approve));
    let (outcome, _) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        tokio::join!(run.execute(vec![], "edit".into()), async {
            waiting.notified().await;
            case.cancel.cancel();
        })
    })
    .await
    .expect("scope validation ignored cancellation");
    assert_eq!(outcome.unwrap(), RunOutcome::Cancelled);
    assert!(case.history_lengths().is_empty());
}

fn historical_result(id: &str, name: &str, status: Status) -> Message {
    Message::Tool {
        result: ToolResult {
            call_id: id.into(),
            name: name.into(),
            status,
            content: "previous observation".into(),
            source: None,
        },
    }
}

#[tokio::test]
async fn resumed_context_keeps_complete_groups_and_omits_stale_receipts() {
    let earlier = vec![
        historical_result("orphan-at-start", "edit", Status::Completed),
        Message::User {
            text: "Earlier request".into(),
        },
        Message::Assistant {
            response: tool_group(),
        },
        historical_result("first", "edit", Status::Completed),
        historical_result("second", "edit", Status::Failed),
        historical_result("third", "edit", Status::Failed),
        Message::Assistant {
            response: tool_group(),
        },
        historical_result("first", "edit", Status::Completed),
        Message::Assistant {
            response: completion(),
        },
        historical_result("provider-call", "different-tool", Status::Completed),
        Message::Assistant {
            response: Completion {
                text: "Earlier answer".into(),
                ..Completion::default()
            },
        },
        historical_result("orphan-at-end", "edit", Status::Completed),
    ];
    let case = Case::new(vec![Completion {
        text: "Answer".into(),
        ..Completion::default()
    }]);
    let outcome = case
        .run(&ReviewAs(Decision::Unavailable))
        .execute(earlier, "Next request".into())
        .await
        .unwrap();
    assert_eq!(outcome, RunOutcome::Completed("Answer".into()));

    let histories = case.script.histories.lock().unwrap();
    assert!(matches!(&histories[0][..], [
        Message::User { .. },
        Message::Assistant { response },
        Message::Tool { result: first },
        Message::Tool { result: second },
        Message::Tool { result: third },
        Message::Assistant { response: earlier },
        Message::User { text }
    ] if response.calls.len() == 3
        && first.call_id == "first" && first.status == Status::Completed
        && second.call_id == "second" && second.status == Status::Failed
        && third.call_id == "third" && third.status == Status::Failed
        && earlier.text == "Earlier answer"
        && text == "Next request"
    ));
    assert!(
        case.registry
            .journal
            .0
            .lock()
            .unwrap()
            .iter()
            .any(|event| matches!(
                event.body,
                EventBody::ContextCompacted {
                    omitted_messages: 6
                }
            ))
    );
}
