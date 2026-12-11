use std::{borrow::Cow, collections::BTreeMap};

use alsvith_core::{
    Call, Completion, Inference, MAX_REASONING_SUMMARY_BYTES, Media, Message, ModelContextOverflow,
    ModelDelta, ModelReply, Usage,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::config::{MediaRefusal, ProviderConfig, ProviderKind, StructuredOutputMode};

mod anthropic;
mod chat;
mod gemini;
mod output;
mod rejection;
mod responses;
mod sampling;

pub(super) use rejection::context_overflow;
pub(super) use responses::completed_responses;

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Protocol {
    Responses,
    ChatCompletions,
    Messages,
    GenerateContent,
}

impl From<ProviderKind> for Protocol {
    fn from(kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::OpenaiResponses | ProviderKind::ChatgptOauth => Self::Responses,
            ProviderKind::OpenaiCompatible | ProviderKind::Openrouter => Self::ChatCompletions,
            ProviderKind::Anthropic => Self::Messages,
            ProviderKind::Gemini => Self::GenerateContent,
        }
    }
}

pub(super) fn request(
    config: &ProviderConfig,
    inference: Inference<'_>,
) -> Result<(String, Value)> {
    config.validate_effort(inference.effort)?;
    let mut history = Cow::Borrowed(inference.history);
    if let Some(kept) = leave_out_media(&history, config) {
        history = Cow::Owned(kept);
    }
    if let Some(retired) = retire_tool_media(&history) {
        history = Cow::Owned(retired);
    }
    let inference = Inference {
        history: &history,
        ..inference
    };
    let protocol = Protocol::from(config.kind);
    let model = &config.model;
    let (route, mut body) = match protocol {
        Protocol::Responses => ("responses".into(), responses::request(config, inference)?),
        Protocol::ChatCompletions => ("chat/completions".into(), chat::request(model, inference)),
        Protocol::Messages => (
            "messages".into(),
            anthropic::request(model, inference, config.prompt_caching.unwrap_or(true))?,
        ),
        Protocol::GenerateContent => (
            format!(
                "models/{}:streamGenerateContent",
                model.trim_start_matches("models/")
            ),
            gemini::request(inference),
        ),
    };
    if let Some(schema) = inference.output_schema {
        match config.structured_mode() {
            // The caller withholds the schema while a deferred format is still pending.
            StructuredOutputMode::Auto
            | StructuredOutputMode::Schema
            | StructuredOutputMode::Final => output::apply(protocol, &mut body, schema),
            StructuredOutputMode::JsonObject => {
                body["response_format"] = json!({"type":"json_object"});
            }
        }
    }
    if config.stream_usage {
        body["stream_options"] = json!({"include_usage":true});
    }
    sampling::apply(protocol, &mut body, &config.sampling);
    if !inference.effort.is_default() {
        let effort = inference.effort.as_str();
        match config.kind {
            ProviderKind::OpenaiResponses
            | ProviderKind::ChatgptOauth
            | ProviderKind::Openrouter => {
                body["reasoning"] = json!({ "effort": effort });
            }
            ProviderKind::OpenaiCompatible => body["reasoning_effort"] = json!(effort),
            ProviderKind::Anthropic => {
                body["output_config"]["effort"] = json!(effort);
                body["thinking"]["type"] = json!("adaptive");
            }
            ProviderKind::Gemini => {
                body["generationConfig"]["thinkingConfig"]["thinkingLevel"] =
                    json!(effort.to_ascii_uppercase());
            }
        }
    }
    if let Some(budget) = config.reasoning_token_budget {
        body["generationConfig"]["thinkingConfig"]["thinkingBudget"] = json!(budget);
    }
    if let Some(summary) = config.reasoning_summary.mode() {
        match protocol {
            Protocol::Responses => body["reasoning"]["summary"] = json!(summary),
            Protocol::GenerateContent => {
                body["generationConfig"]["thinkingConfig"]["includeThoughts"] = json!(true);
            }
            Protocol::Messages => {
                body["thinking"] = json!({"type":"adaptive", "display":"summarized"});
            }
            Protocol::ChatCompletions => {}
        }
    }
    add_body_fields(&mut body, &config.body)?;
    Ok((route, body))
}

/// Adds a connection's own `body` fields to a request. They may add to an object that the
/// request holds but not replace a value in it, so they cannot undo what other settings ask.
fn add_body_fields(body: &mut Value, fields: &BTreeMap<String, Value>) -> Result<()> {
    fn merge<'a>(
        target: &mut serde_json::Map<String, Value>,
        fields: impl IntoIterator<Item = (&'a String, &'a Value)>,
        path: &str,
    ) -> Result<()> {
        for (name, value) in fields {
            let at = if path.is_empty() {
                name.clone()
            } else {
                format!("{path}.{name}")
            };
            match (target.get_mut(name), value) {
                (None, value) => {
                    target.insert(name.clone(), value.clone());
                }
                (Some(Value::Object(held)), Value::Object(more)) => merge(held, more, &at)?,
                (Some(_), _) => bail!(
                    "the connection's body field {at} would replace a value that Alsvith sets. Use the matching connection setting instead"
                ),
            }
        }
        Ok(())
    }
    let Value::Object(body) = body else {
        bail!("a request body must be a JSON object");
    };
    merge(body, fields, "")
}

/// Checks a connection's `body` fields against the fields that every request to it holds, so
/// that settings validation reports a conflict before the first turn.
pub(super) fn check_body(config: &ProviderConfig) -> Result<()> {
    let history = [Message::user("Check the connection settings.")];
    let tools = [alsvith_core::ToolSpec {
        name: "check".into(),
        description: "Check the connection settings.".into(),
        schema: json!({"type":"object", "properties":{}}),
        needs_operator: false,
    }];
    request(
        config,
        Inference {
            instructions: "Check the connection settings.",
            history: &history,
            tools: &tools,
            max_output_tokens: 1,
            effort: alsvith_core::ReasoningEffort::default(),
            output_schema: None,
        },
    )
    .map(drop)
}

/// The most pictures and documents that tool results bring to one request. Older ones give way
/// to a note, so that a session of screenshots stays within request size limits.
const MAX_REQUEST_TOOL_MEDIA: usize = 8;

/// History with only the newest `MAX_REQUEST_TOOL_MEDIA` pictures and documents from tool
/// results, or `None` when every one of them fits.
fn retire_tool_media(history: &[Message]) -> Option<Vec<Message>> {
    let tool_media = |message: &Message| match message {
        Message::Tool { result } => result.media.len(),
        _ => 0,
    };
    let total: usize = history.iter().map(tool_media).sum();
    let mut excess = total
        .checked_sub(MAX_REQUEST_TOOL_MEDIA)
        .filter(|&n| n > 0)?;
    Some(
        history
            .iter()
            .map(|message| match message {
                Message::Tool { result } if excess > 0 && !result.media.is_empty() => {
                    let count = excess.min(result.media.len());
                    excess -= count;
                    let mut result = result.clone();
                    let retired: Vec<_> = result.media.drain(..count).collect();
                    let kind = media_kind(&retired);
                    result.content.push_str(&format!(
                        "\n\n[{} no longer sent to the model. Call the tool again to see {}.]",
                        match count {
                            1 => format!("1 {kind} from this result is"),
                            count => format!("{count} {kind}s from this result are"),
                        },
                        if count == 1 { "it" } else { "them" },
                    ));
                    Message::Tool { result }
                }
                message => message.clone(),
            })
            .collect(),
    )
}

/// What notes call a group of media: pictures, documents, or attachments when it holds both.
fn media_kind(media: &[Media]) -> &'static str {
    let documents = media.iter().filter(|media| media.is_document()).count();
    match documents {
        0 => "picture",
        documents if documents == media.len() => "document",
        _ => "attachment",
    }
}

/// History without the pictures and documents the connection cannot send, with a note in
/// their place, or `None` when it can send every one.
fn leave_out_media(history: &[Message], config: &ProviderConfig) -> Option<Vec<Message>> {
    let refusal = |media: &Media| config.media_refusal(&media.media_type);
    if !history
        .iter()
        .flat_map(Message::media)
        .any(|media| refusal(media).is_some())
    {
        return None;
    }
    Some(
        history
            .iter()
            .map(|message| {
                let mut kept = Vec::new();
                // What was left out and why, in the order the reasons first apply.
                let mut left_out: Vec<(&str, String, usize)> = Vec::new();
                for media in message.media() {
                    let Some(refusal) = refusal(media) else {
                        kept.push(media.clone());
                        continue;
                    };
                    let (kind, reason) = match refusal {
                        MediaRefusal::NoPictures => {
                            ("picture", "this model does not take pictures".to_owned())
                        }
                        MediaRefusal::NoDocuments => (
                            "document",
                            "this model does not read PDF documents".to_owned(),
                        ),
                        MediaRefusal::MediaType => (
                            "picture",
                            format!("this model does not take {} pictures", media.media_type),
                        ),
                    };
                    match left_out.iter_mut().find(|(_, known, _)| *known == reason) {
                        Some((.., count)) => *count += 1,
                        None => left_out.push((kind, reason, 1)),
                    }
                }
                if left_out.is_empty() {
                    return message.clone();
                }
                let note: String = left_out
                    .iter()
                    .map(|(kind, reason, count)| {
                        let subject = match count {
                            1 => format!("1 {kind} was"),
                            count => format!("{count} {kind}s were"),
                        };
                        format!("\n\n[{subject} left out of this request because {reason}.]")
                    })
                    .collect();
                match message {
                    Message::User { text, .. } => Message::User {
                        text: format!("{text}{note}"),
                        media: kept,
                    },
                    Message::Tool { result } => {
                        let mut result = result.clone();
                        result.content.push_str(&note);
                        result.media = kept;
                        Message::Tool { result }
                    }
                    Message::Assistant { .. } => message.clone(),
                }
            })
            .collect(),
    )
}

fn add_block(messages: &mut Vec<Value>, role: &str, container: &str, block: Value) {
    if let Some(blocks) = messages
        .last_mut()
        .filter(|last| last["role"] == role)
        .and_then(|last| last[container].as_array_mut())
    {
        blocks.push(block);
    } else {
        let mut message = json!({"role":role});
        message[container] = json!([block]);
        messages.push(message);
    }
}

fn result_text(result: &alsvith_core::ToolResult) -> String {
    json!({"status":result.status, "output":result.content, "source":result.source}).to_string()
}

#[derive(Default)]
struct PartialCall {
    id: String,
    name: String,
    arguments: String,
    initial: Option<Value>,
    closed: bool,
}

impl PartialCall {
    fn progress(&self, index: u64, emit: &mut impl FnMut(ModelDelta<'_>)) {
        emit(ModelDelta::ToolCallProgress {
            index,
            name: &self.name,
            argument_bytes: self.arguments.len(),
        });
    }
}

pub(super) struct Decoder {
    protocol: Protocol,
    structured: bool,
    response: Completion,
    reasoning_summary: String,
    summary_part: Option<(u64, u64)>,
    anthropic_content: anthropic::Content,
    partial: BTreeMap<u64, PartialCall>,
    stop: Option<String>,
    terminal_frame: bool,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    thought_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    cache_write_tokens: Option<u64>,
    output_started: bool,
}

impl Decoder {
    pub(super) fn new(kind: ProviderKind, structured: bool) -> Self {
        Self {
            protocol: kind.into(),
            structured,
            response: Completion::default(),
            reasoning_summary: String::new(),
            summary_part: None,
            anthropic_content: anthropic::Content::default(),
            partial: BTreeMap::new(),
            stop: None,
            terminal_frame: false,
            input_tokens: None,
            output_tokens: None,
            thought_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            output_started: false,
        }
    }

    pub(super) fn done(&mut self) {
        if self.protocol == Protocol::ChatCompletions {
            self.terminal_frame = true;
        }
    }

    pub(super) fn can_finish(&self) -> bool {
        self.terminal_frame
    }

    /// Whether the stream has produced no text, summary or tool call so far.
    pub(super) fn silent(&self) -> bool {
        !self.output_started
            && self.partial.is_empty()
            && self.response.calls.is_empty()
            && self.stop.is_none()
    }

    pub(super) fn push(
        &mut self,
        value: &Value,
        mut emit: impl FnMut(ModelDelta<'_>),
    ) -> Result<()> {
        if let Some(error) = rejection::stream_error(value) {
            if context_overflow(self.protocol, error) {
                ensure!(
                    !self.output_started
                        && self.partial.is_empty()
                        && self.response.calls.is_empty(),
                    "model reported context overflow after starting its response"
                );
                return Err(ModelContextOverflow.into());
            }
            bail!("model stream returned an error");
        }
        match self.protocol {
            Protocol::Responses => self.push_responses(value, &mut emit)?,
            Protocol::ChatCompletions => self.push_chat(value, &mut emit)?,
            Protocol::Messages => self.push_anthropic(value, &mut emit)?,
            Protocol::GenerateContent => self.push_gemini(value, &mut emit)?,
        }
        ensure!(
            self.response.text.len() <= 256 * 1024 && self.partial.len() <= 128,
            "model output exceeds limits"
        );
        Ok(())
    }

    fn text(&mut self, text: &str, emit: &mut impl FnMut(ModelDelta<'_>)) {
        self.output_started |= !text.is_empty();
        self.response.text.push_str(text);
        emit(ModelDelta::Text(text));
    }

    fn summary(&mut self, text: &str, emit: &mut impl FnMut(ModelDelta<'_>)) {
        let summary = append_summary(&mut self.reasoning_summary, text);
        if !summary.is_empty() {
            self.output_started = true;
            emit(ModelDelta::ReasoningSummary(summary));
        }
    }

    pub(super) fn finish(mut self) -> Result<ModelReply> {
        let valid = match self.protocol {
            Protocol::Responses => responses::is_complete(&self),
            Protocol::ChatCompletions => chat::is_complete(&self),
            Protocol::Messages => anthropic::is_complete(&self),
            Protocol::GenerateContent => gemini::is_complete(&self),
        };
        if !valid {
            bail!(match self.stop.as_deref() {
                Some("length" | "max_tokens" | "MAX_TOKENS") => {
                    "model used its output token budget before completing".to_owned()
                }
                // A provider's own reason helps only when it is a plain identifier.
                Some(reason)
                    if !reason.is_empty()
                        && reason.len() <= 40
                        && reason
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_') =>
                {
                    format!(
                        "model stream ended without a supported complete response (stop reason: {reason})"
                    )
                }
                _ => "model stream ended without a supported complete response".to_owned(),
            });
        }
        for (_, call) in self.partial {
            ensure!(
                !call.id.is_empty() && !call.name.is_empty(),
                "incomplete model tool call"
            );
            let arguments = if call.arguments.is_empty() {
                call.initial.unwrap_or_else(|| json!({}))
            } else {
                parse_args(&call.arguments)?
            };
            self.response.calls.push(Call {
                id: call.id,
                name: call.name,
                arguments,
                continuation: None,
            });
        }
        if self.protocol == Protocol::Messages
            && let Some(call) = self.response.calls.first_mut()
        {
            call.continuation = self.anthropic_content.continuation()?;
        }
        let output_tokens = self
            .output_tokens
            .or_else(|| self.thought_tokens.map(|_| 0))
            .map(|tokens| tokens.saturating_add(self.thought_tokens.unwrap_or_default()));
        if let (Some(input_tokens), Some(output_tokens)) = (self.input_tokens, output_tokens) {
            let cache_read_tokens = self.cache_read_tokens.unwrap_or_default();
            let cache_write_tokens = self.cache_write_tokens.unwrap_or_default();
            let input_tokens = if self.protocol == Protocol::Messages {
                input_tokens
                    .saturating_add(cache_read_tokens)
                    .saturating_add(cache_write_tokens)
            } else {
                input_tokens
            };
            self.response.usage = Some(Usage {
                input_tokens,
                output_tokens,
                cache_read_tokens,
                cache_write_tokens,
            });
        }
        Ok(ModelReply {
            completion: self.response,
            reasoning_summary: self.reasoning_summary,
            fallback: None,
        })
    }
}

fn append_summary<'a>(summary: &mut String, text: &'a str) -> &'a str {
    let available = MAX_REASONING_SUMMARY_BYTES.saturating_sub(summary.len());
    let fragment = &text[..text.floor_char_boundary(available)];
    summary.push_str(fragment);
    fragment
}

fn required<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .with_context(|| format!("model stream omitted {key}"))
}

fn parse_args(text: &str) -> Result<Value> {
    serde_json::from_str(text)
        .map_err(|_| anyhow::anyhow!("model returned invalid tool argument JSON"))
}
