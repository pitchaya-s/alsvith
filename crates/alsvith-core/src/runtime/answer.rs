use anyhow::{Context, Result};
use serde_json::Value;
use uuid::Uuid;

use crate::{AnswerCommit, Event, EventBody};

use super::Run;

impl Run<'_> {
    pub(super) async fn commit_answer(
        &self,
        id: Uuid,
        response: EventBody,
        structured_output: Option<Value>,
        allow_steering: bool,
    ) -> Result<Option<Vec<Event>>> {
        let mut reply = self.event(id, response);
        let end = self.event(
            id,
            EventBody::RunFinished {
                outcome: "completed".into(),
                detail: None,
                structured_output,
            },
        );
        let commit = self
            .journal
            .append_answer(&reply, &end, allow_steering)
            .await
            .with_context(|| format!("could not commit the final answer for run {id}"))?;
        match commit {
            AnswerCommit::Completed(sequences) => {
                self.emit_pair([reply, end], sequences);
                Ok(None)
            }
            AnswerCommit::Steered {
                reply_sequence,
                messages,
            } => {
                reply.sequence = Some(reply_sequence);
                (self.emit)(reply);
                Ok(Some(messages))
            }
        }
    }

    pub(super) fn emit_pair(&self, events: [Event; 2], sequences: [i64; 2]) {
        for (mut event, sequence) in events.into_iter().zip(sequences) {
            event.sequence = Some(sequence);
            (self.emit)(event);
        }
    }
}
