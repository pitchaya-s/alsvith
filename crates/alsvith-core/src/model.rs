use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    io,
    time::Duration,
};

use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    Call, ReasoningEffort, TokenPrices, ToolResult, ToolSpec,
    tools::{MAX_TOOL_CALLS, valid_call_ids},
};

const MAX_RESPONSE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Completion {
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub calls: Vec<Call>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

impl Completion {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            encoded_bytes(self)? <= MAX_RESPONSE_BYTES,
            "model response exceeds the size limit"
        );
        ensure!(
            self.calls.len() <= MAX_TOOL_CALLS as usize,
            "model returned too many tool calls"
        );
        ensure!(
            valid_call_ids(&self.calls),
            "invalid model tool call identifiers"
        );
        Ok(())
    }
}

pub(crate) fn encoded_bytes(value: &(impl Serialize + ?Sized)) -> Result<usize> {
    struct Counter(usize);

    impl io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, value)?;
    Ok(counter.0)
}

pub const MAX_REASONING_SUMMARY_BYTES: usize = 32 * 1024;

/// The model reply and its display metadata. Only the completion enters history.
#[derive(Default)]
pub struct ModelReply {
    pub completion: Completion,
    pub reasoning_summary: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Usage {
    /// All input tokens including any cache reads and writes.
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default, skip_serializing_if = "zero")]
    pub cache_read_tokens: u64,
    #[serde(default, skip_serializing_if = "zero")]
    pub cache_write_tokens: u64,
}

fn zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "role", rename_all = "snake_case")]
pub enum Message {
    User { text: String },
    Assistant { response: Completion },
    Tool { result: ToolResult },
}

pub struct RecordedMessage {
    pub sequence: Option<i64>,
    pub message: Message,
}

#[derive(Default)]
pub struct RunHistory {
    pub messages: Vec<RecordedMessage>,
    pub checkpoint: Option<ContextCheckpoint>,
}

impl From<Vec<Message>> for RunHistory {
    fn from(messages: Vec<Message>) -> Self {
        Self {
            messages: messages
                .into_iter()
                .map(|message| RecordedMessage {
                    sequence: None,
                    message,
                })
                .collect(),
            checkpoint: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ContextCheckpoint {
    pub first_sequence: i64,
    pub through_sequence: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_through_sequence: Option<i64>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
}

#[derive(Clone, Copy, Debug)]
pub struct Inference<'a> {
    pub instructions: &'a str,
    pub history: &'a [Message],
    pub tools: &'a [ToolSpec],
    pub max_output_tokens: u32,
    pub effort: ReasoningEffort,
    pub output_schema: Option<&'a Value>,
}

/// A final response contract can request a native schema and validate the result.
#[async_trait]
pub trait OutputContract: Send + Sync {
    fn schema(&self) -> &Value;
    async fn validate(&self, text: &str) -> Result<Value>;
}

#[derive(Clone, Copy, Debug)]
pub enum ModelDelta<'a> {
    Text(&'a str),
    ReasoningSummary(&'a str),
    ToolCallProgress {
        index: u64,
        name: &'a str,
        argument_bytes: usize,
    },
}

pub type ModelSink<'a> = Box<dyn FnMut(ModelDelta<'_>) + Send + 'a>;

/// An explicitly transient inference failure eligible for a bounded retry.
///
/// Providers can return this error for a transient HTTP status, a transport failure, or a
/// stream that ends before it has produced any output. Once text, a summary or a tool call
/// has started, failures must use an ordinary error. The runtime also refuses to retry a
/// request that has emitted a delta. The message should be safe to show in the run journal.
#[derive(Debug)]
pub struct ModelUnavailable {
    message: String,
    retry_after: Option<Duration>,
}

impl ModelUnavailable {
    pub fn new(message: impl Into<String>, retry_after: Option<Duration>) -> Self {
        Self {
            message: message.into(),
            retry_after,
        }
    }

    pub fn retry_after(&self) -> Option<Duration> {
        self.retry_after
    }
}

impl Display for ModelUnavailable {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for ModelUnavailable {}

/// The provider rejected a model input before returning any response content.
/// Retrying this error requires a smaller input. Adapters must not use it
/// after they receive assistant output or a tool proposal.
#[derive(Debug)]
pub struct ModelContextOverflow;

impl Display for ModelContextOverflow {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str("model rejected the input because it exceeds its context window")
    }
}

impl Error for ModelContextOverflow {}

#[async_trait]
pub trait Model: Send + Sync {
    fn label(&self) -> &str;

    fn prices(&self) -> Option<TokenPrices> {
        None
    }

    /// Streams provisional output and returns the complete model reply.
    ///
    /// Use [`ModelUnavailable`] for transient failures before the stream produces output
    /// and [`ModelContextOverflow`] for explicit input-limit rejections before output.
    async fn generate(
        &self,
        inference: Inference<'_>,
        emit: ModelSink<'_>,
        cancel: CancellationToken,
    ) -> Result<ModelReply>;
}
