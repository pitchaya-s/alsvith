mod tool_batch;

use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::question::{QuestionReply, QuestionRequest};
use crate::{
    Completion, Fallback, ModelSpend, Plan, RecoveryCheckpoint, Review, ToolResult, Usage,
};

pub use tool_batch::ToolBatchState;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Event {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub sequence: Option<i64>,
    #[serde(flatten)]
    pub body: EventBody,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextUsage {
    pub estimated_input_tokens: usize,
    pub window: usize,
    pub reserved_output: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub excerpted_tool_results: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkpoint_through_sequence: Option<i64>,
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelPurpose {
    Inference,
    Compaction,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EventBody {
    RunStarted {
        model: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        planning: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery: Option<RecoveryCheckpoint>,
    },
    UserMessage {
        text: String,
        // Sessions saved by earlier versions name the field `images`.
        #[serde(default, alias = "images", skip_serializing_if = "Vec::is_empty")]
        media: Vec<crate::Media>,
    },
    UserSteering {
        request_id: Uuid,
        text: String,
        /// The finish check that produced this message. Absent for a message from the user.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check: Option<String>,
    },
    RunPaused,
    RunResumed,
    RunRecovered {
        next_step: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        planning: bool,
    },
    ModelStarted {
        step: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context: Option<ContextUsage>,
    },
    ModelRequestStarted {
        id: Uuid,
        purpose: ModelPurpose,
        reserved: ModelSpend,
    },
    ModelRequestFinished {
        id: Uuid,
        spent: ModelSpend,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
        elapsed_ms: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        first_delta_ms: Option<u64>,
        /// The connection that answered in place of the run's model.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<Box<Fallback>>,
    },
    ModelRetryScheduled {
        step: u32,
        attempt: u32,
        wait_millis: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_unix_ms: Option<u64>,
    },
    TextDelta {
        text: String,
        #[serde(default)]
        step: u32,
    },
    ReasoningSummaryDelta {
        text: String,
        step: u32,
    },
    ToolCallProgress {
        step: u32,
        index: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        argument_bytes: usize,
    },
    ModelFinished {
        response: Completion,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reasoning_summary: String,
    },
    ContextCompacted {
        omitted_messages: usize,
    },
    ContextOverflowRetry {
        step: u32,
        estimated_input_tokens: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        input_budget_bytes: Option<usize>,
    },
    ContextCompactionStarted {
        first_sequence: i64,
        through_sequence: i64,
    },
    ContextCheckpoint {
        checkpoint: crate::ContextCheckpoint,
    },
    ContextCompactionFailed {
        reason: String,
    },
    McpUnavailable {
        server: String,
        summary: String,
    },
    ApprovalRequired {
        review: Review,
    },
    ApprovalResolved {
        id: Uuid,
        approved: bool,
    },
    ApprovalReused {
        id: Uuid,
        grant: Uuid,
        call_id: String,
        tool: String,
    },
    QuestionAsked {
        question: Box<QuestionRequest>,
    },
    QuestionReplied {
        id: Uuid,
        reply: QuestionReply,
    },
    ToolStarted {
        id: Uuid,
        call_id: String,
        name: String,
        plan: Plan,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recovery_hint: Option<String>,
    },
    ToolFinished {
        id: Option<Uuid>,
        result: ToolResult,
    },
    EffectAcknowledged {
        id: Uuid,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        restored: bool,
    },
    ConversationRevised {
        view: Uuid,
        preserved: Uuid,
    },
    WorkspaceRewound {
        id: Uuid,
        before: i64,
        edits: Vec<Uuid>,
        changes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_view: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        recovery_files: Vec<PathBuf>,
    },
    WorkspaceRedone {
        id: Uuid,
        before: i64,
        edits: Vec<Uuid>,
        changes: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        conversation_view: Option<Uuid>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        recovery_files: Vec<PathBuf>,
    },
    WorkspaceRestorationsInherited {
        edits: Vec<Uuid>,
    },
    RunFinished {
        outcome: String,
        detail: Option<String>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "present_json"
        )]
        structured_output: Option<Value>,
    },
}

fn present_json<'de, D: serde::Deserializer<'de>>(value: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(value).map(Some)
}

pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

pub enum AnswerCommit {
    Completed([i64; 2]),
    Steered {
        reply_sequence: i64,
        messages: Vec<Event>,
    },
}

#[async_trait]
pub trait Journal: Send + Sync {
    async fn append(&self, event: &Event) -> Result<i64>;

    /// Commits a run start and its user message together, in that order.
    async fn append_run_start(&self, start: &Event, input: &Event) -> Result<[i64; 2]>;

    /// Commits the receipts closing an interrupted batch and its recovery marker together.
    async fn append_recovery(&self, _events: &[Event]) -> Result<Vec<i64>> {
        anyhow::bail!("the journal does not support run recovery")
    }

    /// Commits a reply without tool calls together with the event that follows it.
    ///
    /// A reply left alone at the end of an interrupted run would be replayed as a conversation
    /// that ends on the model's own words.
    async fn append_reply_and(&self, reply: &Event, next: &Event) -> Result<[i64; 2]> {
        Ok([self.append(reply).await?, self.append(next).await?])
    }

    /// Commits the final reply with its outcome or the steering messages that continue the run.
    async fn append_answer(
        &self,
        reply: &Event,
        finished: &Event,
        allow_steering: bool,
    ) -> Result<AnswerCommit>;

    async fn steering_pending(&self, _run: Uuid) -> Result<bool> {
        Ok(false)
    }

    /// Atomically journals the pending user messages and acknowledges their queue entries.
    async fn take_steering(&self, _run: Uuid) -> Result<Vec<Event>> {
        Ok(Vec::new())
    }

    async fn pause_requested(&self) -> Result<bool> {
        Ok(false)
    }

    /// Authorizes a matching saved approval and records its use in one transaction.
    async fn reuse_approval(&self, _run: Uuid, _review: &Review) -> Result<Option<Event>> {
        Ok(None)
    }

    /// Waits for a reply committed to this session's journal by an operator.
    async fn await_question(&self, _request: &QuestionRequest) -> Result<Option<Event>> {
        Ok(None)
    }
}
