//! Connections that answer in place of an unavailable one.

use std::{sync::Mutex, time::Duration};

use alsvith_core::{
    Fallback, Inference, Message, Model, ModelReply, ModelSink, ModelUnavailable, ReasoningEffort,
};
use anyhow::Result;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::HttpModel;
use crate::config::MediaRefusal;

pub(super) struct Fallbacks {
    models: Vec<HttpModel>,
    cooldown: Duration,
    /// Why and until when each connection is passed over. The selected model comes first.
    resting: Mutex<Vec<Option<Rest>>>,
}

#[derive(Clone)]
struct Rest {
    until: Instant,
    reason: String,
}

impl Fallbacks {
    pub(super) fn new(models: Vec<HttpModel>, cooldown: Duration) -> Self {
        let resting = Mutex::new(vec![None; models.len() + 1]);
        Self {
            models,
            cooldown,
            resting,
        }
    }

    pub(super) fn models(&self) -> &[HttpModel] {
        &self.models
    }

    /// Ask the selected model and then each fallback in order, passing over connections that
    /// failed recently. When every connection is resting, all of them are tried.
    pub(super) async fn generate(
        &self,
        primary: &HttpModel,
        inference: Inference<'_>,
        mut emit: ModelSink<'_>,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        let (order, passed_over) = self.order();
        let mut failures: Vec<_> = passed_over
            .map(|reason| format!("{}: {reason}", primary.label))
            .into_iter()
            .collect();
        let mut retry_after: Option<Duration> = None;
        for index in order {
            let model = match index {
                0 => primary,
                _ => &self.models[index - 1],
            };
            // A fallback whose settings refuse the conversation's media would only fail too.
            let refusal = inference
                .history
                .iter()
                .flat_map(Message::media)
                .find_map(|media| match model.media_refusal(&media.media_type) {
                    Some(MediaRefusal::NoPictures) => Some("does not take pictures"),
                    Some(MediaRefusal::NoDocuments) => Some("does not read PDF documents"),
                    _ => None,
                });
            if index > 0
                && let Some(reason) = refusal
            {
                failures.push(format!("{}: {reason}", model.label));
                continue;
            }
            let effort = if model.validate_effort(inference.effort).is_ok() {
                inference.effort
            } else {
                ReasoningEffort::default()
            };
            let mut emitted = false;
            let result = model
                .answer(
                    Inference {
                        effort,
                        ..inference
                    },
                    Box::new(|delta| {
                        emitted = true;
                        emit(delta);
                    }),
                    cancel.clone(),
                )
                .await;
            let error = match result {
                Ok(mut reply) => {
                    self.lock()[index] = None;
                    if index > 0 {
                        reply.fallback = Some(Fallback {
                            model: model.label.clone(),
                            reason: failures.first().cloned().unwrap_or_default(),
                            prices: model.prices(),
                        });
                    }
                    return Ok(reply);
                }
                Err(error) => error,
            };
            // Output that has started cannot be taken back, and a cancelled turn stops here.
            if emitted || cancel.is_cancelled() {
                return Err(error);
            }
            let wait = match error.downcast_ref::<ModelUnavailable>() {
                Some(unavailable) => unavailable.retry_after(),
                // The selected model refused the request itself, which another connection
                // would not change.
                None if index == 0 => return Err(error),
                None => None,
            };
            if let Some(wait) = wait {
                retry_after = Some(retry_after.map_or(wait, |shortest| shortest.min(wait)));
            }
            let reason = format!("{error:#}");
            failures.push(format!("{}: {reason}", model.label));
            self.lock()[index] = Some(Rest {
                until: Instant::now() + wait.unwrap_or(self.cooldown),
                reason,
            });
        }
        Err(ModelUnavailable::new(
            format!("no connection answered. {}", failures.join("; ")),
            retry_after,
        )
        .into())
    }

    /// The connections to try, and why the selected model is passed over when it is.
    fn order(&self) -> (Vec<usize>, Option<String>) {
        let now = Instant::now();
        let resting = self.lock();
        let ready: Vec<_> = resting
            .iter()
            .enumerate()
            .filter(|(_, rest)| rest.as_ref().is_none_or(|rest| rest.until <= now))
            .map(|(index, _)| index)
            .collect();
        if ready.is_empty() {
            return ((0..resting.len()).collect(), None);
        }
        let passed_over = resting[0]
            .as_ref()
            .filter(|_| ready[0] != 0)
            .map(|rest| rest.reason.clone());
        (ready, passed_over)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Option<Rest>>> {
        self.resting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}
