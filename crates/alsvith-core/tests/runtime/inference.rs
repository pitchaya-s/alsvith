use std::{collections::VecDeque, sync::Mutex, time::Duration};

use alsvith_core::*;
use anyhow::{Result, anyhow};
use async_trait::async_trait;
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

use super::{Case, ReviewAs, call, completion, receipts};

enum Reply {
    Complete(Completion),
    Error(anyhow::Error),
    StreamThenError(anyhow::Error),
    Pending,
}

struct Attempt {
    started: Instant,
    history: Vec<Message>,
}

struct RetryModel {
    replies: Mutex<VecDeque<Reply>>,
    attempts: Mutex<Vec<Attempt>>,
    returned: Notify,
}

impl RetryModel {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().collect()),
            attempts: Mutex::default(),
            returned: Notify::new(),
        }
    }
}

#[async_trait]
impl Model for RetryModel {
    fn label(&self) -> &str {
        "retry fixture"
    }

    async fn generate(
        &self,
        request: Inference<'_>,
        mut emit: ModelSink<'_>,
        _: CancellationToken,
    ) -> Result<ModelReply> {
        self.attempts.lock().unwrap().push(Attempt {
            started: Instant::now(),
            history: request.history.to_vec(),
        });
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected attempt");
        let result = match reply {
            Reply::Complete(completion) => {
                emit(ModelDelta::Text(&completion.text));
                Ok(ModelReply {
                    completion,
                    ..ModelReply::default()
                })
            }
            Reply::Error(error) => Err(error),
            Reply::StreamThenError(error) => {
                emit(ModelDelta::Text("text delivered"));
                Err(error)
            }
            Reply::Pending => std::future::pending().await,
        };
        self.returned.notify_one();
        result
    }
}

fn unavailable(retry_after: Option<Duration>) -> anyhow::Error {
    ModelUnavailable::new("fixture temporarily unavailable", retry_after).into()
}

fn answer() -> Reply {
    Reply::Complete(Completion {
        text: "answer".into(),
        ..Completion::default()
    })
}

#[tokio::test]
async fn typed_retry_honors_retry_after_and_reuses_the_logical_step() {
    let retry_after = Duration::from_millis(300);
    let model = RetryModel::new([
        Reply::Error(unavailable(Some(retry_after)).context("provider")),
        answer(),
    ]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.steps = 1;
    let outcome = run.execute(vec![], "question").await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed("answer".into()));
    let attempts = model.attempts.lock().unwrap();
    assert_eq!(attempts.len(), 2);
    assert!(attempts[1].started.duration_since(attempts[0].started) >= retry_after);
    for attempt in attempts.iter() {
        assert!(matches!(&attempt.history[..], [Message::User { text, .. }] if text == "question"));
    }
    let events = case.registry.journal.0.lock().unwrap();
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.body, EventBody::ModelStarted { step: 1, .. }))
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event.body, EventBody::ModelFinished { .. }))
            .count(),
        1
    );
}

#[tokio::test]
async fn unclassified_errors_and_errors_after_a_delta_never_retry() {
    for reply in [
        Reply::Error(anyhow!("model endpoint returned HTTP 503")),
        Reply::Error(anyhow!("model disconnected after a metadata frame")),
        Reply::StreamThenError(unavailable(None)),
        Reply::StreamThenError(ModelContextOverflow.into()),
    ] {
        let model = RetryModel::new([reply]);
        let case = Case::new(vec![]);
        let mut run = case.run(&ReviewAs(Decision::Approve));
        run.model = &model;
        let outcome = run.execute(vec![], "question").await.unwrap();
        assert!(matches!(outcome, RunOutcome::Failed(_)));
        assert_eq!(model.attempts.lock().unwrap().len(), 1);
        let events = case.registry.journal.0.lock().unwrap();
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.body, EventBody::ModelFinished { .. }))
        );
        assert!(matches!(
            events.last().unwrap().body,
            EventBody::RunFinished { .. }
        ));
    }
}

#[test]
fn retry_budget_defaults_for_existing_serialized_settings_and_validates_its_bounds() {
    let defaults: Budget = serde_json::from_str(r#"{"steps":2}"#).unwrap();
    assert_eq!(defaults.model_retries, 2);
    let disabled: Budget = serde_json::from_str(r#"{"model_retries":0}"#).unwrap();
    assert_eq!(disabled.model_retries, 0);
    assert!(disabled.validate(8192).is_ok());
    let excessive: Budget = serde_json::from_str(r#"{"model_retries":6}"#).unwrap();
    assert!(excessive.validate(8192).is_err());
}

#[tokio::test]
async fn a_zero_retry_budget_disables_typed_retries() {
    let model = RetryModel::new([Reply::Error(unavailable(None))]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.model_retries = 0;
    let outcome = run.execute(vec![], "question").await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Failed("fixture temporarily unavailable".into())
    );
    assert_eq!(model.attempts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn retries_share_one_turn_budget_and_never_replay_a_committed_effect() {
    let model = RetryModel::new([
        Reply::Error(unavailable(None)),
        Reply::Complete(completion()),
        Reply::Error(unavailable(None)),
        Reply::Complete(Completion {
            calls: vec![call("follow-up")],
            ..Completion::default()
        }),
        Reply::Error(unavailable(None)),
    ]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.model_retries = 2;
    let outcome = run.execute(vec![], "edit").await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Failed("fixture temporarily unavailable".into())
    );
    let attempts = model.attempts.lock().unwrap();
    assert_eq!(
        attempts
            .iter()
            .map(|attempt| attempt.history.len())
            .collect::<Vec<_>>(),
        [1, 1, 3, 3, 5]
    );
    let events = case.registry.journal.0.lock().unwrap();
    assert!(matches!(
        &receipts(&events)[..],
        [
            (Some(_), "provider-call", Status::Completed),
            (Some(_), "follow-up", Status::Completed)
        ]
    ));
}

#[tokio::test]
async fn retry_after_outside_the_turn_deadline_never_dispatches_another_request() {
    let model = RetryModel::new([Reply::Error(unavailable(Some(Duration::MAX)))]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.wall_seconds = 1;
    let outcome = run.execute(vec![], "question").await.unwrap();
    assert!(matches!(outcome, RunOutcome::Failed(detail)
        if detail.contains("retry would exceed the turn time limit")
            && detail.contains("temporarily unavailable")
    ));
    assert_eq!(model.attempts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_retried_request_is_cancelled_at_the_original_deadline() {
    let model = RetryModel::new([Reply::Error(unavailable(None)), Reply::Pending]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.wall_seconds = 1;
    let outcome = run.execute(vec![], "question").await.unwrap();
    assert_eq!(
        outcome,
        RunOutcome::Failed("turn exceeded its time limit".into())
    );
    assert_eq!(model.attempts.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn cancellation_interrupts_retry_after() {
    let model = RetryModel::new([Reply::Error(unavailable(Some(Duration::from_secs(10))))]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    let (outcome, _) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(run.execute(vec![], "question"), async {
            model.returned.notified().await;
            case.cancel.cancel();
        })
    })
    .await
    .expect("retry wait ignored cancellation");
    assert_eq!(outcome.unwrap(), RunOutcome::Cancelled);
    assert_eq!(model.attempts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn scope_revocation_in_backoff_prevents_retry() {
    let model = RetryModel::new([Reply::Error(unavailable(None))]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    let (outcome, _) = tokio::join!(run.execute(vec![], "question"), async {
        model.returned.notified().await;
        case.registry
            .changed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    });
    assert_eq!(
        outcome.unwrap(),
        RunOutcome::Blocked("scope was revoked".into())
    );
    assert_eq!(model.attempts.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn pictures_reach_the_model_and_the_journal_with_their_prompt() {
    let picture = Image {
        media_type: "image/png".into(),
        data: "iVBORw0KGgo=".into(),
    };
    let model = RetryModel::new([answer()]);
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    let prompt = Prompt {
        text: "Describe the chart.".into(),
        images: vec![picture.clone()],
    };
    let outcome = run.execute(vec![], prompt).await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed("answer".into()));
    let attempts = model.attempts.lock().unwrap();
    assert!(matches!(
        &attempts[0].history[..],
        [Message::User { text, images }] if text == "Describe the chart." && images == std::slice::from_ref(&picture)
    ));
    let events = case.registry.journal.0.lock().unwrap();
    assert!(events.iter().any(|event| matches!(
        &event.body,
        EventBody::UserMessage { images, .. } if images == std::slice::from_ref(&picture)
    )));
}

#[tokio::test]
async fn a_prompt_with_too_many_or_malformed_pictures_does_not_start() {
    let picture = |media_type: &str, data: &str| Image {
        media_type: media_type.into(),
        data: data.into(),
    };
    let case = Case::new(vec![]);
    let run = case.run(&ReviewAs(Decision::Approve));
    let attempt = |images: Vec<Image>| {
        run.execute(
            vec![],
            Prompt {
                text: "Describe these.".into(),
                images,
            },
        )
    };
    let error = attempt(vec![
        picture("image/png", "iVBORw0KGgo=");
        MAX_PROMPT_IMAGES + 1
    ])
    .await
    .unwrap_err();
    assert!(
        error.to_string().contains("at most 8 pictures"),
        "{error:#}"
    );
    let error = attempt(vec![picture("image/svg+xml", "PHN2Zy8+")])
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("PNG, JPEG, GIF or WebP"),
        "{error:#}"
    );
    let error = attempt(vec![picture("image/png", "not base64!")])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("base64"), "{error:#}");
    assert!(case.registry.journal.0.lock().unwrap().is_empty());
}

/// Answers every request from a fallback connection whose prices differ from its own.
struct FallbackModel {
    own: TokenPrices,
    fallback: TokenPrices,
}

#[async_trait]
impl Model for FallbackModel {
    fn label(&self) -> &str {
        "primary fixture"
    }

    fn prices(&self) -> Option<TokenPrices> {
        Some(self.own)
    }

    async fn generate(
        &self,
        _: Inference<'_>,
        mut emit: ModelSink<'_>,
        _: CancellationToken,
    ) -> Result<ModelReply> {
        emit(ModelDelta::Text("answer"));
        Ok(ModelReply {
            completion: Completion {
                text: "answer".into(),
                usage: Some(Usage {
                    input_tokens: 1_000_000,
                    output_tokens: 0,
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                }),
                ..Completion::default()
            },
            fallback: Some(Fallback {
                model: "backup fixture".into(),
                reason: "model endpoint returned HTTP 429 Too Many Requests".into(),
                prices: Some(self.fallback),
            }),
            ..ModelReply::default()
        })
    }
}

#[tokio::test]
async fn a_fallback_reply_is_charged_at_the_prices_of_the_model_that_answered() {
    let prices = |input: &str| -> TokenPrices {
        serde_json::from_str(&format!(r#"{{"input":{input},"output":1}}"#)).unwrap()
    };
    let model = FallbackModel {
        own: prices("1"),
        fallback: prices("3"),
    };
    let case = Case::new(vec![]);
    let mut run = case.run(&ReviewAs(Decision::Approve));
    run.model = &model;
    run.budget.steps = 1;
    let outcome = run.execute(vec![], "question").await.unwrap();
    assert_eq!(outcome, RunOutcome::Completed("answer".into()));
    let events = case.registry.journal.0.lock().unwrap();
    let (spent, fallback) = events
        .iter()
        .find_map(|event| match &event.body {
            EventBody::ModelRequestFinished {
                spent, fallback, ..
            } => Some((*spent, fallback.as_deref().cloned())),
            _ => None,
        })
        .unwrap();
    assert_eq!(spent.cost_usd.unwrap().micros(), 3_000_000);
    let fallback = fallback.unwrap();
    assert_eq!(fallback.model, "backup fixture");
    assert!(fallback.reason.contains("429"));
}
