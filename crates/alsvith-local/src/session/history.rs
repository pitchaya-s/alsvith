use alsvith_core::{Call, EventBody, Status, ToolBatchState};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ForkDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default)]
    pub has_sources: bool,
}

#[derive(Default)]
pub(crate) struct TurnHistory {
    pending: std::vec::IntoIter<Call>,
    batch: ToolBatchState,
}

impl TurnHistory {
    pub(crate) fn is_settled(&self) -> bool {
        self.pending.len() == 0 && self.batch.is_idle()
    }

    pub(crate) fn record(&mut self, event: &EventBody) -> bool {
        match event {
            EventBody::ModelStarted { .. }
            | EventBody::ModelRequestStarted { .. }
            | EventBody::ModelRequestFinished { .. }
            | EventBody::RunRecovered { .. }
            | EventBody::UserSteering { .. }
            | EventBody::ModelRetryScheduled { .. }
            | EventBody::ContextCompacted { .. }
            | EventBody::ContextOverflowRetry { .. }
            | EventBody::ContextCompactionStarted { .. }
            | EventBody::ContextCompactionFailed { .. }
            | EventBody::ContextCheckpoint { .. } => self.is_settled(),
            EventBody::RunPaused | EventBody::RunResumed => self.batch.is_idle(),
            EventBody::ModelFinished { response, .. } => {
                if !self.is_settled() {
                    return false;
                }
                self.pending = response.calls.clone().into_iter();
                true
            }
            EventBody::ToolFinished { result, .. } => {
                if result.status == Status::Uncertain
                    || self.batch.record(self.pending.as_slice(), event).is_err()
                {
                    return false;
                }
                self.pending.next();
                true
            }
            _ => self
                .batch
                .record(self.pending.as_slice(), event)
                .unwrap_or(false),
        }
    }
}
