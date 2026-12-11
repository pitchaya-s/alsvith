use std::{
    error::Error,
    fmt::{self, Display, Formatter},
    io,
    time::Duration,
};

use anyhow::{Result, ensure};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    Call, ReasoningEffort, TokenPrices, ToolResult, ToolSpec,
    tools::{MAX_TOOL_CALLS, valid_call_ids},
};

const MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// The most pictures and documents one prompt carries.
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
/// The media type of the documents that models read.
pub const DOCUMENT_MEDIA_TYPE: &str = "application/pdf";
/// The largest PDF document, in bytes.
pub const MAX_DOCUMENT_FILE_BYTES: usize = 10 * 1024 * 1024;
const MAX_DOCUMENT_BYTES: usize = MAX_DOCUMENT_FILE_BYTES.div_ceil(3) * 4;
/// The bytes a document page counts for. Providers read a page as its text and often as a
/// picture of it as well, which comes to a few thousand tokens.
const DOCUMENT_PAGE_CONTEXT_BYTES: usize = 8 * 1024;
/// The bytes assumed per page of a PDF that keeps its page objects compressed. Text pages are
/// usually smaller and scanned pages larger, so the estimate errs on neither side by much.
const DOCUMENT_BYTES_PER_PAGE: usize = 64 * 1024;
/// More pages than providers commonly read from one document.
const MAX_DOCUMENT_PAGES: usize = 100;

/// A picture or a PDF document that goes to the model with a message or a tool result.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Media {
    /// One of `image/png`, `image/jpeg`, `image/gif`, `image/webp` and `application/pdf`.
    pub media_type: String,
    /// The file in standard base64.
    pub data: String,
}

impl Media {
    pub fn is_document(&self) -> bool {
        self.media_type == DOCUMENT_MEDIA_TYPE
    }

    pub fn validate(&self) -> Result<()> {
        let limit = if self.is_document() {
            MAX_DOCUMENT_BYTES
        } else {
            ensure!(
                IMAGE_MEDIA_TYPES.contains(&self.media_type.as_str()),
                "pictures must be PNG, JPEG, GIF or WebP, and documents PDF"
            );
            MAX_IMAGE_BYTES
        };
        let digits = self.data.trim_end_matches('=');
        ensure!(
            !digits.is_empty()
                && self.data.len() <= limit
                && self.data.len().is_multiple_of(4)
                && self.data.len() - digits.len() <= 2
                && digits
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'+' || byte == b'/'),
            "a picture must be base64 data of a file up to 5 MiB, and a document of one up to 10 MiB"
        );
        Ok(())
    }

    /// The bytes this counts for when the context is measured, in place of its encoded length.
    pub(crate) fn context_bytes(&self) -> usize {
        if self.is_document() {
            self.pages() * DOCUMENT_PAGE_CONTEXT_BYTES
        } else {
            IMAGE_CONTEXT_BYTES
        }
    }

    /// An estimate of a document's pages: the page objects it shows, or else its size.
    fn pages(&self) -> usize {
        let counted = STANDARD
            .decode(&self.data)
            .map_or(0, |pdf| count_pages(&pdf));
        let pages = if counted > 0 {
            counted
        } else {
            self.file_bytes() / DOCUMENT_BYTES_PER_PAGE
        };
        pages.clamp(1, MAX_DOCUMENT_PAGES)
    }

    /// The size of the file that the base64 data encodes.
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

/// What a turn starts from: the prompt text and the pictures and documents that go with it.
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

/// The bytes that messages fill in a request, with each picture and document counted for what
/// it costs the model rather than its encoded length.
pub(crate) fn context_bytes(messages: &[Message]) -> Result<usize> {
    let encoded = encoded_bytes(messages)?;
    let media = messages.iter().flat_map(Message::media);
    Ok(media.fold(encoded, |bytes, media| {
        bytes - media.data.len() + media.context_bytes()
    }))
}

/// The page objects of a PDF, `/Type /Page` without the `/Pages` that group them.
fn count_pages(pdf: &[u8]) -> usize {
    const MARKER: &[u8] = b"/Type";
    let mut pages = 0;
    let mut rest = pdf;
    while let Some(at) = rest
        .windows(MARKER.len())
        .position(|window| window == MARKER)
    {
        rest = &rest[at + MARKER.len()..];
        if let Some(name) = rest.trim_ascii_start().strip_prefix(b"/Page")
            && !name.first().is_some_and(u8::is_ascii_alphanumeric)
        {
            pages += 1;
        }
    }
    pages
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

    fn document(pdf: &[u8]) -> Media {
        Media {
            media_type: DOCUMENT_MEDIA_TYPE.into(),
            data: STANDARD.encode(pdf),
        }
    }

    #[test]
    fn documents_may_be_larger_than_pictures_but_only_as_pdf() {
        // Base64 comes in groups of three bytes, so a limit can be passed only by a whole group.
        let large = vec![0; MAX_IMAGE_FILE_BYTES + 3];
        assert!(document(&large).validate().is_ok());
        let picture = Media {
            media_type: "image/png".into(),
            data: STANDARD.encode(&large),
        };
        assert!(picture.validate().is_err());
        assert!(
            document(&vec![0; MAX_DOCUMENT_FILE_BYTES])
                .validate()
                .is_ok()
        );
        assert!(
            document(&vec![0; MAX_DOCUMENT_FILE_BYTES + 3])
                .validate()
                .is_err()
        );
        let other = Media {
            media_type: "application/zip".into(),
            data: STANDARD.encode(b"PK"),
        };
        let error = other.validate().unwrap_err();
        assert!(error.to_string().contains("documents PDF"), "{error}");
    }

    #[test]
    fn page_objects_are_counted_without_the_tree_that_groups_them() {
        let pdf = b"%PDF-1.7\n1 0 obj << /Type /Pages /Kids [2 0 R 3 0 R] /Count 2 >>\n\
            2 0 obj << /Type /Page /Parent 1 0 R >>\n3 0 obj <</Type/Page/Parent 1 0 R>>\n\
            4 0 obj << /Type /PageLabel >>\n%%EOF";
        assert_eq!(count_pages(pdf), 2);
        assert_eq!(count_pages(b"%PDF-1.7\n/Type"), 0);
    }

    #[test]
    fn a_document_counts_for_its_pages() -> Result<()> {
        let two_pages = b"%PDF-1.7 << /Type /Page >> << /Type /Page >>";
        assert_eq!(
            document(two_pages).context_bytes(),
            2 * DOCUMENT_PAGE_CONTEXT_BYTES
        );
        // Compressed page objects leave the size to estimate the pages.
        let compressed = vec![0; 10 * DOCUMENT_BYTES_PER_PAGE];
        assert_eq!(
            document(&compressed).context_bytes(),
            10 * DOCUMENT_PAGE_CONTEXT_BYTES
        );
        assert_eq!(
            document(b"%PDF-1.7").context_bytes(),
            DOCUMENT_PAGE_CONTEXT_BYTES
        );
        let huge = vec![0; MAX_DOCUMENT_FILE_BYTES];
        assert_eq!(
            document(&huge).context_bytes(),
            MAX_DOCUMENT_PAGES * DOCUMENT_PAGE_CONTEXT_BYTES
        );

        let with_document = [Message::User {
            text: "Summarize the report.".into(),
            media: vec![document(&compressed)],
        }];
        let base = context_bytes(&[Message::user("Summarize the report.")])?;
        let measured = context_bytes(&with_document)?;
        assert!(measured > base + 10 * DOCUMENT_PAGE_CONTEXT_BYTES);
        assert!(measured < base + 10 * DOCUMENT_PAGE_CONTEXT_BYTES + 256);
        Ok(())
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
