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
/// The most pictures one prompt carries.
pub const MAX_PROMPT_MEDIA: usize = 8;
/// The largest picture file, in bytes.
pub const MAX_IMAGE_FILE_BYTES: usize = 5 * 1024 * 1024;
/// The largest picture in its base64 form.
pub const MAX_IMAGE_BYTES: usize = MAX_IMAGE_FILE_BYTES.div_ceil(3) * 4;
/// The bytes a picture counts for when the context is measured. Providers charge a picture by
/// its size in pixels rather than its encoded length. This covers a typical screenshot at the
/// context budget's three bytes per token.
pub(crate) const IMAGE_CONTEXT_BYTES: usize = 4 * 1024;
const IMAGE_MEDIA_TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];

/// A picture sent with a user message.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Media {
    /// One of `image/png`, `image/jpeg`, `image/gif` and `image/webp`.
    pub media_type: String,
    /// The image file in standard base64.
    pub data: String,
}

impl Media {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            IMAGE_MEDIA_TYPES.contains(&self.media_type.as_str()),
            "pictures must be PNG, JPEG, GIF or WebP"
        );
        let digits = self.data.trim_end_matches('=');
        ensure!(
            !digits.is_empty()
                && self.data.len() <= MAX_IMAGE_BYTES
                && self.data.len().is_multiple_of(4)
                && self.data.len() - digits.len() <= 2
                && digits
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/'),
            "a picture must be base64 data of a file up to 5 MiB"
        );
        Ok(())
    }

    /// The size of the picture file that the base64 data encodes.
    pub fn file_bytes(&self) -> usize {
        let padding = self
            .data
            .bytes()
            .rev()
            .take_while(|&byte| byte == b'=')
            .count();
        (self.data.len() / 4 * 3).saturating_sub(padding)
    }

    /// The `data:` URL that some providers take in place of separate fields.
    pub fn data_url(&self) -> String {
        format!("data:{};base64,{}", self.media_type, self.data)
    }
}

/// What a turn starts from: the prompt text and the pictures that go with it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Prompt {
    pub text: String,
    pub media: Vec<Media>,
}

impl From<String> for Prompt {
    fn from(text: String) -> Self {
        Self {
            text,
            media: Vec::new(),
        }
    }
}

impl From<&str> for Prompt {
    fn from(text: &str) -> Self {
        text.to_owned().into()
    }
}

impl From<Prompt> for Message {
    fn from(prompt: Prompt) -> Self {
        Message::User {
            text: prompt.text,
            media: prompt.media,
        }
    }
}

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
    /// Set when another connection answered because the selected model was unavailable.
    pub fallback: Option<Fallback>,
}

/// A reply that a fallback connection gave in place of the selected model.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Fallback {
    /// The label of the model that answered.
    pub model: String,
    /// Why the selected model did not answer.
    pub reason: String,
    /// The answering model's prices. The request's cost is settled at these.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prices: Option<TokenPrices>,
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
    User {
        text: String,
        // Sessions saved by earlier versions name the field `images`.
        #[serde(default, alias = "images", skip_serializing_if = "Vec::is_empty")]
        media: Vec<Media>,
    },
    Assistant {
        response: Completion,
    },
    Tool {
        result: ToolResult,
    },
}

impl Message {
    /// A user message of text alone.
    pub fn user(text: impl Into<String>) -> Self {
        Message::User {
            text: text.into(),
            media: Vec::new(),
        }
    }

    /// The pictures the message carries, from the user or from a tool.
    pub fn media(&self) -> &[Media] {
        match self {
            Message::User { media, .. } => media,
            Message::Tool { result } => &result.media,
            Message::Assistant { .. } => &[],
        }
    }
}

/// The bytes that messages fill in a request, with each picture counted as
/// `IMAGE_CONTEXT_BYTES` instead of its encoded length.
pub(crate) fn context_bytes(messages: &[Message]) -> Result<usize> {
    let encoded = encoded_bytes(messages)?;
    let media = messages.iter().flat_map(Message::media);
    Ok(media.fold(encoded, |bytes, image| {
        bytes - image.data.len() + IMAGE_CONTEXT_BYTES
    }))
}

/// `context_bytes` for one message, without the brackets of a list.
pub(crate) fn message_bytes(message: &Message) -> Result<usize> {
    Ok(context_bytes(std::slice::from_ref(message))? - 2)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_saved_with_images_still_load_their_pictures() {
        let picture = serde_json::json!([{"media_type": "image/png", "data": "iVBORw0KGgo="}]);
        let message: Message = serde_json::from_value(serde_json::json!({
            "role": "user", "text": "Look.", "images": picture,
        }))
        .unwrap();
        assert_eq!(message.media().len(), 1);
        let result: Message = serde_json::from_value(serde_json::json!({
            "role": "tool",
            "result": {
                "call_id": "call", "name": "files_read", "status": "completed",
                "content": "A picture.", "source": null, "images": picture,
            },
        }))
        .unwrap();
        assert_eq!(result.media().len(), 1);
        let event: crate::EventBody = serde_json::from_value(serde_json::json!({
            "event": "user_message", "text": "Look.", "images": picture,
        }))
        .unwrap();
        assert!(matches!(event, crate::EventBody::UserMessage { media, .. } if media.len() == 1));
        let saved = serde_json::to_value(&message).unwrap();
        assert!(saved.get("images").is_none() && saved["media"].is_array());
    }

    #[test]
    fn a_picture_counts_for_its_context_cost_and_not_its_encoded_length() -> Result<()> {
        let picture = Media {
            media_type: "image/png".into(),
            data: "A".repeat(400_000),
        };
        let text_only = [Message::user("Describe the chart.")];
        let with_picture = [Message::User {
            text: "Describe the chart.".into(),
            media: vec![picture.clone(), picture],
        }];
        let base = context_bytes(&text_only)?;
        let measured = context_bytes(&with_picture)?;
        assert!(measured > base + 2 * IMAGE_CONTEXT_BYTES);
        assert!(measured < base + 2 * IMAGE_CONTEXT_BYTES + 256);
        assert_eq!(message_bytes(&with_picture[0])?, measured - 2);
        Ok(())
    }

    #[test]
    fn a_picture_reports_the_size_of_the_file_it_encodes() {
        let picture = |data: &str| Media {
            media_type: "image/gif".into(),
            data: data.into(),
        };
        assert_eq!(picture("R0lGODlh").file_bytes(), 6);
        assert_eq!(picture("R0lGODk=").file_bytes(), 5);
        assert_eq!(picture("R0lGOA==").file_bytes(), 4);
        assert_eq!(MAX_IMAGE_BYTES % 4, 0);
        assert!(MAX_IMAGE_FILE_BYTES.div_ceil(3) * 4 <= MAX_IMAGE_BYTES);
    }

    #[test]
    fn picture_data_must_be_padded_base64() {
        let picture = |data: &str| Media {
            media_type: "image/webp".into(),
            data: data.into(),
        };
        for data in ["UklGRg==", "UklGRiQ=", "UklGRiQA", "a+/9"] {
            assert!(picture(data).validate().is_ok(), "{data}");
        }
        for data in [
            "", "====", "Ukl=RiQA", "UklGR===", "UklGRiQ", "Ukl GRiQ", "UklGRiQ-",
        ] {
            assert!(picture(data).validate().is_err(), "{data}");
        }
    }

    #[test]
    fn a_text_message_is_stored_without_an_empty_picture_list() -> Result<()> {
        let stored = serde_json::to_value(Message::user("hello"))?;
        assert_eq!(stored, serde_json::json!({"role":"user", "text":"hello"}));
        let read: Message = serde_json::from_value(stored)?;
        assert!(read.media().is_empty());
        Ok(())
    }
}
