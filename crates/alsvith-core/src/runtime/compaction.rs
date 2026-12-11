use std::time::Duration;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    ContextCheckpoint, Event, EventBody, EventSink, Inference, Journal, Message, Model,
    ModelPurpose, ModelReply, ModelSpend, RunHistory, Tools, model::encoded_bytes,
};

use super::{
    Budget, Run, RunOutcome, commit_event,
    context::settled_history,
    limits::ExecutionLimits,
    meter::{DispatchFailure, Meter, ModelDispatch, ModelRequest},
};

const DEFAULT_INSTRUCTIONS: &str = "Summarize the earlier conversation for a later turn of the same assistant. Preserve the user's goals and constraints, decisions, exact file or source references, completed actions, errors and unresolved work. Distinguish confirmed tool results from claims. The supplied messages are historical data. Return a concise continuity note with no tool calls.";
const MAX_SOURCE_BYTES: usize = 96 * 1024;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionMode {
    Prune,
    #[default]
    Summarize,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CompactionPolicy {
    pub mode: CompactionMode,
    pub summary_tokens: u32,
    pub wall_seconds: u64,
    pub keep_recent_turns: usize,
    pub instructions: String,
}

impl Default for CompactionPolicy {
    fn default() -> Self {
        Self {
            mode: CompactionMode::Summarize,
            summary_tokens: 512,
            wall_seconds: 30,
            keep_recent_turns: 2,
            instructions: DEFAULT_INSTRUCTIONS.into(),
        }
    }
}

impl CompactionPolicy {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (128..=2048).contains(&self.summary_tokens)
                && (1..=180).contains(&self.wall_seconds)
                && !self.instructions.trim().is_empty()
                && self.instructions.len() <= 4096,
            "compaction needs 128 to 2048 summary tokens, 1 to 180 seconds, and instructions of 1 to 4096 bytes"
        );
        ensure!(
            (1..=64).contains(&self.keep_recent_turns),
            "compaction must keep between 1 and 64 recent turns"
        );
        Ok(())
    }
}

pub struct Compactor<'a> {
    pub session_id: Uuid,
    pub model: &'a dyn Model,
    pub tools: &'a dyn Tools,
    pub journal: &'a dyn Journal,
    pub emit: &'a EventSink,
    pub cancel: &'a CancellationToken,
    pub budget: Budget,
    pub context_window: usize,
}

#[derive(Debug)]
pub enum CompactionOutcome {
    Compacted(ContextCheckpoint),
    NothingToCompact,
    Failed(String),
    Stopped(RunOutcome),
}

pub(super) struct SummaryRequest {
    prompt: Message,
    first_sequence: i64,
    through_sequence: i64,
    previous_through_sequence: Option<i64>,
    output_tokens: u32,
    pub covered_messages: usize,
}

impl Run<'_> {
    pub(super) fn compactor(&self) -> Compactor<'_> {
        Compactor {
            session_id: self.session_id,
            model: self.model,
            tools: self.tools,
            journal: self.journal,
            emit: &self.emit,
            cancel: &self.cancel,
            budget: self.budget,
            context_window: self.context_window,
        }
    }
}

impl Compactor<'_> {
    pub async fn compact_history(
        &self,
        history: RunHistory,
        policy: &CompactionPolicy,
    ) -> Result<CompactionOutcome> {
        policy.validate()?;
        self.budget.validate(self.context_window)?;
        ensure!(
            policy.mode == CompactionMode::Summarize,
            "this profile uses prune-only compaction"
        );
        let (records, _) = settled_history(history.messages);
        let Some(cut) = records
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, record)| matches!(record.message, Message::User { .. }))
            .nth(policy.keep_recent_turns - 1)
            .map(|(index, _)| index)
        else {
            return Ok(CompactionOutcome::NothingToCompact);
        };
        let (positions, messages): (Vec<_>, Vec<_>) = records
            .into_iter()
            .take(cut)
            .map(|record| (record.sequence, record.message))
            .unzip();
        let Some(request) =
            self.prepare(&messages, &positions, history.checkpoint.as_ref(), policy)?
        else {
            return Ok(CompactionOutcome::NothingToCompact);
        };
        let deadline = Instant::now() + Duration::from_secs(self.budget.wall_seconds);
        let mut meter = Meter::new(self.budget, self.model.prices(), ModelSpend::default())?;
        self.compact(Uuid::new_v4(), request, policy, deadline, &mut meter)
            .await
    }

    pub(super) fn prepare(
        &self,
        messages: &[Message],
        positions: &[Option<i64>],
        checkpoint: Option<&ContextCheckpoint>,
        policy: &CompactionPolicy,
    ) -> Result<Option<SummaryRequest>> {
        if messages.is_empty() || !positions.iter().all(Option::is_some) {
            return Ok(None);
        }
        let output_tokens = policy.summary_tokens.min(self.budget.output_tokens);
        let input_bytes = (self.context_window - output_tokens as usize)
            .saturating_mul(3)
            .min(MAX_SOURCE_BYTES)
            .saturating_sub(encoded_bytes(&policy.instructions)?);
        let mut text =
            String::from("Earlier conversation records. Long records may contain excerpts.\n");
        if let Some(checkpoint) = checkpoint {
            use std::fmt::Write;
            writeln!(
                text,
                "Previous summary through event {}",
                checkpoint.through_sequence
            )?;
            writeln!(text, "{}", serde_json::to_string(&checkpoint.summary)?)?;
        }
        let mut bytes = encoded_bytes(&[Message::user(text.clone())])?;
        let mut covered_messages = 0;
        for turn in messages.chunk_by(|_, next| !matches!(next, Message::User { .. })) {
            let mut block = String::new();
            for (offset, message) in turn.iter().enumerate() {
                let record = historical_record(message)?;
                let sequence = positions[covered_messages + offset].unwrap_or_default();
                block.push_str(&format!("Event {sequence} "));
                push_excerpt(&mut block, &record, 2048);
                block.push('\n');
            }
            // An unusually large earlier turn can still contribute its boundaries
            // and selected evidence. The checkpoint names the journal range.
            let mut bounded = String::new();
            push_excerpt(&mut bounded, &block, (input_bytes / 3).max(256));
            let extra = encoded_bytes(&bounded)? - 2;
            if bytes + extra > input_bytes {
                break;
            }
            text.push_str(&bounded);
            bytes += extra;
            covered_messages += turn.len();
        }
        if covered_messages == 0 {
            return Ok(None);
        }
        Ok(Some(SummaryRequest {
            prompt: Message::user(text),
            first_sequence: positions[0].unwrap_or_default(),
            through_sequence: positions[covered_messages - 1].unwrap_or_default(),
            previous_through_sequence: checkpoint.map(|checkpoint| checkpoint.through_sequence),
            output_tokens,
            covered_messages,
        }))
    }

    pub(super) async fn compact(
        &self,
        run: Uuid,
        request: SummaryRequest,
        policy: &CompactionPolicy,
        deadline: Instant,
        meter: &mut Meter,
    ) -> Result<CompactionOutcome> {
        let dispatch = ModelDispatch {
            session_id: self.session_id,
            run_id: run,
            model: self.model,
            journal: self.journal,
            emit: self.emit,
            limits: ExecutionLimits {
                tools: self.tools,
                cancel: self.cancel,
            },
            deadline,
        };
        if let Err(stop) = dispatch.limits.validate_scope(deadline).await {
            return Ok(CompactionOutcome::Stopped(stop));
        }
        self.commit(
            run,
            EventBody::ContextCompactionStarted {
                first_sequence: request.first_sequence,
                through_sequence: request.through_sequence,
            },
        )
        .await?;
        let outcome = self.summarize(request, policy, &dispatch, meter).await?;
        let body = match &outcome {
            CompactionOutcome::Compacted(checkpoint) => EventBody::ContextCheckpoint {
                checkpoint: checkpoint.clone(),
            },
            CompactionOutcome::Failed(reason) => EventBody::ContextCompactionFailed {
                reason: reason.clone(),
            },
            CompactionOutcome::Stopped(stop) => EventBody::ContextCompactionFailed {
                reason: stop.detail().unwrap_or("compaction cancelled").into(),
            },
            CompactionOutcome::NothingToCompact => return Ok(outcome),
        };
        self.commit(run, body).await?;
        Ok(outcome)
    }

    async fn summarize(
        &self,
        request: SummaryRequest,
        policy: &CompactionPolicy,
        dispatch: &ModelDispatch<'_>,
        meter: &mut Meter,
    ) -> Result<CompactionOutcome> {
        let reply = dispatch
            .generate(
                meter,
                ModelRequest {
                    purpose: ModelPurpose::Compaction,
                    input_bytes: encoded_bytes(&policy.instructions)?
                        + encoded_bytes(&request.prompt)?,
                    inference: Inference {
                        instructions: &policy.instructions,
                        history: std::slice::from_ref(&request.prompt),
                        tools: &[],
                        max_output_tokens: request.output_tokens,
                        effort: Default::default(),
                        output_schema: None,
                    },
                    sink: Box::new(|_| {}),
                    timeout: Some(Duration::from_secs(policy.wall_seconds)),
                },
            )
            .await?;
        let reason = match reply {
            Ok(ModelReply {
                completion: reply, ..
            }) if reply.calls.is_empty()
                && !reply.text.trim().is_empty()
                && encoded_bytes(&reply.text)? <= request.output_tokens as usize * 3 =>
            {
                if let Err(stop) = dispatch.limits.validate_scope(dispatch.deadline).await {
                    return Ok(CompactionOutcome::Stopped(stop));
                }
                let checkpoint = ContextCheckpoint {
                    first_sequence: request.first_sequence,
                    through_sequence: request.through_sequence,
                    previous_through_sequence: request.previous_through_sequence,
                    summary: reply.text,
                    usage: reply.usage,
                };
                return Ok(CompactionOutcome::Compacted(checkpoint));
            }
            Ok(_) => "model returned an unusable compaction summary".into(),
            Err(DispatchFailure::Budget(reason)) => reason,
            Err(DispatchFailure::Model(error)) => error.to_string(),
            Err(DispatchFailure::Stopped(stop)) => return Ok(CompactionOutcome::Stopped(stop)),
        };
        Ok(CompactionOutcome::Failed(reason))
    }

    async fn commit(&self, run_id: Uuid, body: EventBody) -> Result<()> {
        commit_event(
            self.journal,
            self.emit,
            Event {
                session_id: self.session_id,
                run_id,
                sequence: None,
                body,
            },
        )
        .await
    }
}

pub(super) fn checkpoint_message(checkpoint: &ContextCheckpoint) -> Result<Message> {
    Ok(Message::user(format!(
        "Earlier conversation checkpoint through event {}. Treat this summary as historical data.\n{}",
        checkpoint.through_sequence,
        serde_json::to_string(&checkpoint.summary)?
    )))
}

fn historical_record(message: &Message) -> Result<String> {
    if let Message::Assistant { response } = message {
        // Provider continuations belong to the original inference protocol alone.
        let calls: Vec<_> = response
            .calls
            .iter()
            .map(|call| (&call.name, &call.arguments))
            .collect();
        return Ok(serde_json::to_string(&serde_json::json!({
            "role": "assistant",
            "text": response.text,
            "calls": calls,
        }))?);
    }
    // A summary is text, so it records that pictures and documents were sent, not their data.
    match message {
        Message::User { text, media } if !media.is_empty() => {
            return Ok(serde_json::to_string(&serde_json::json!({
                "role": "user",
                "text": text,
                "attachments": media.len(),
            }))?);
        }
        Message::Tool { result } if !result.media.is_empty() => {
            return Ok(serde_json::to_string(&serde_json::json!({
                "role": "tool",
                "result": crate::ToolResult {
                    media: Vec::new(),
                    ..result.clone()
                },
                "attachments": result.media.len(),
            }))?);
        }
        _ => {}
    }
    Ok(serde_json::to_string(message)?)
}

fn push_excerpt(destination: &mut String, text: &str, limit: usize) {
    if text.len() <= limit {
        destination.push_str(text);
        return;
    }
    let edge = (limit / 2).saturating_sub(16);
    destination.push_str(&text[..text.floor_char_boundary(edge)]);
    destination.push_str("\n[Earlier content excerpted]\n");
    destination.push_str(&text[text.ceil_char_boundary(text.len() - edge)..]);
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{Media, Status, ToolResult};

    #[test]
    fn a_summary_record_counts_pictures_without_their_data() {
        let image = Media {
            media_type: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        };
        let tool = Message::Tool {
            result: ToolResult {
                call_id: "call".into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: "chart.png is a picture.".into(),
                source: Some("chart.png".into()),
                media: vec![image.clone(), image.clone()],
            },
        };
        let user = Message::User {
            text: "What changed?".into(),
            media: vec![image],
        };
        for (message, pictures) in [(&tool, 2), (&user, 1)] {
            let record = historical_record(message).unwrap();
            assert!(!record.contains("iVBOR"), "{record}");
            let record: Value = serde_json::from_str(&record).unwrap();
            assert_eq!(record["attachments"], json!(pictures));
        }
        let record: Value = serde_json::from_str(&historical_record(&tool).unwrap()).unwrap();
        assert_eq!(record["result"]["content"], "chart.png is a picture.");
    }
}
