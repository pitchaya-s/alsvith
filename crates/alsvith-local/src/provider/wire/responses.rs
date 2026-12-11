use alsvith_core::{Call, Completion, Inference, Media, Message, ModelDelta, ModelReply, Usage};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::config::{ProviderConfig, ProviderKind};

use super::{Decoder, append_summary, parse_args, required, result_text};

pub(super) fn is_complete(decoder: &Decoder) -> bool {
    decoder.terminal_frame && decoder.stop.as_deref() == Some("completed")
}

pub(super) fn request(config: &ProviderConfig, inference: Inference<'_>) -> Result<Value> {
    let tools = inference.tools;
    let mut body = json!({
        "model": config.model, "stream": true, "store": false,
        "instructions": inference.instructions, "input": history(inference.history),
        "max_output_tokens": inference.max_output_tokens,
        "tools": tools.iter().map(|tool| json!({
            "type":"function", "name":tool.name, "description":tool.description,
            "parameters":tool.schema, "strict":false,
        })).collect::<Vec<_>>(),
    });
    if config.kind == ProviderKind::ChatgptOauth {
        let fields = body.as_object_mut().context("request must be an object")?;
        fields.remove("max_output_tokens");
        if let Some(functions) = fields.remove("tools")
            && !tools.is_empty()
        {
            fields.insert(
                "tools".into(),
                json!([{"type":"namespace", "name":"harness",
                "description":"Tools executed by the local Alsvith runtime", "tools":functions}]),
            );
        }
    }
    if inference.instructions.is_empty() {
        body.as_object_mut()
            .context("request must be an object")?
            .remove("instructions");
    }
    Ok(body)
}

fn history(history: &[Message]) -> Vec<Value> {
    let mut input = Vec::new();
    for message in history {
        match message {
            Message::User { text, media } if media.is_empty() => {
                input.push(json!({"role":"user", "content":text}))
            }
            Message::User { text, media } => {
                let mut content = vec![json!({"type":"input_text", "text":text})];
                content.extend(input_media(media));
                input.push(json!({"role":"user", "content":content}));
            }
            Message::Assistant { response } => {
                if !response.text.is_empty() {
                    input.push(json!({"role":"assistant", "content":response.text}));
                }
                input.extend(response.calls.iter().map(|call| {
                    let mut item = json!({
                        "type":"function_call", "call_id":call.id, "name":call.name,
                        "arguments":call.arguments.to_string(),
                    });
                    if let Some(namespace) = call
                        .continuation
                        .as_ref()
                        .and_then(|data| data["namespace"].as_str())
                    {
                        item["namespace"] = json!(namespace);
                    }
                    item
                }));
            }
            Message::Tool { result } => {
                let mut output = json!(result_text(result));
                if !result.media.is_empty() {
                    let mut content = vec![json!({"type":"input_text", "text":output})];
                    content.extend(input_media(&result.media));
                    output = json!(content);
                }
                input.push(json!({
                    "type":"function_call_output", "call_id":result.call_id, "output":output,
                }));
            }
        }
    }
    input
}

/// Input items for pictures and documents, with documents numbered for their file names.
fn input_media(media: &[Media]) -> impl Iterator<Item = Value> + '_ {
    let mut documents = 0;
    media.iter().map(move |media| {
        if media.is_document() {
            documents += 1;
            json!({
                "type":"input_file", "filename":format!("document-{documents}.pdf"),
                "file_data":media.data_url(),
            })
        } else {
            json!({"type":"input_image", "image_url":media.data_url()})
        }
    })
}

impl Decoder {
    pub(super) fn push_responses(
        &mut self,
        value: &Value,
        emit: &mut impl FnMut(ModelDelta<'_>),
    ) -> Result<()> {
        let event_type = value["type"].as_str().unwrap_or_default();
        self.output_started |= event_type.starts_with("response.output_item.")
            || event_type.starts_with("response.reasoning_")
            || event_type.starts_with("response.function_call_arguments.");
        match event_type {
            "response.refusal.delta" if self.structured => {
                bail!("model declined structured output")
            }
            "response.output_text.delta" | "response.refusal.delta" => {
                if let Some(text) = value["delta"].as_str() {
                    self.text(text, emit);
                }
            }
            "response.reasoning_summary_text.delta" => {
                let part = (
                    value["output_index"].as_u64().unwrap_or_default(),
                    value["summary_index"].as_u64().unwrap_or_default(),
                );
                if self
                    .summary_part
                    .replace(part)
                    .is_some_and(|prior| prior != part)
                {
                    self.summary("\n\n", emit);
                }
                self.summary(required(value, "delta")?, emit);
            }
            "response.output_item.added" if value["item"]["type"] == "function_call" => {
                if let Some(index) = value["output_index"].as_u64() {
                    let call = self.partial.entry(index).or_default();
                    call.name = value["item"]["name"].as_str().unwrap_or_default().into();
                    call.arguments = value["item"]["arguments"]
                        .as_str()
                        .unwrap_or_default()
                        .into();
                    call.progress(index, emit);
                }
            }
            "response.function_call_arguments.delta" => {
                if let Some(index) = value["output_index"].as_u64()
                    && let Some(delta) = value["delta"].as_str()
                {
                    let call = self.partial.entry(index).or_default();
                    call.arguments.push_str(delta);
                    call.progress(index, emit);
                }
            }
            "response.completed" => {
                let ModelReply {
                    mut completion,
                    reasoning_summary,
                    ..
                } = completed_responses(&value["response"], self.structured)?;
                if self.reasoning_summary.is_empty() && !reasoning_summary.is_empty() {
                    emit(ModelDelta::ReasoningSummary(&reasoning_summary));
                }
                if !reasoning_summary.is_empty() {
                    self.reasoning_summary = reasoning_summary;
                }
                if self.response.text.is_empty() && !completion.text.is_empty() {
                    emit(ModelDelta::Text(&completion.text));
                }
                if completion.text.is_empty() {
                    completion.text = std::mem::take(&mut self.response.text);
                }
                self.response = completion;
                self.partial.clear();
                self.stop = Some("completed".into());
                self.terminal_frame = true;
            }
            "response.incomplete"
                if value["response"]["incomplete_details"]["reason"] == "max_output_tokens" =>
            {
                bail!("model used its output token budget before completing")
            }
            "response.failed" | "response.incomplete" => {
                bail!("model response did not complete")
            }
            _ => {}
        }
        Ok(())
    }
}

pub(in crate::provider) fn completed_responses(
    response: &Value,
    structured: bool,
) -> Result<ModelReply> {
    if response["incomplete_details"]["reason"] == "max_output_tokens" {
        bail!("model used its output token budget before completing");
    }
    ensure!(
        response["status"] == "completed",
        "model response did not complete"
    );
    let outputs = response["output"]
        .as_array()
        .context("model response has no output items")?;
    let mut completion = Completion::default();
    let mut reasoning_summary = String::new();
    for item in outputs {
        match item["type"].as_str() {
            Some("function_call") => completion.calls.push(Call {
                id: required(item, "call_id")?.into(),
                name: required(item, "name")?.into(),
                arguments: parse_args(required(item, "arguments")?)?,
                continuation: item["namespace"]
                    .as_str()
                    .map(|namespace| json!({"namespace":namespace})),
            }),
            Some("message") => {
                for part in item["content"].as_array().into_iter().flatten() {
                    ensure!(
                        !structured || (part["type"] != "refusal" && part["refusal"].is_null()),
                        "model declined structured output"
                    );
                    if let Some(text) = part["text"].as_str().or_else(|| part["refusal"].as_str()) {
                        completion.text.push_str(text);
                    }
                }
            }
            Some("reasoning") => {
                for part in item["summary"].as_array().into_iter().flatten() {
                    if part["type"] == "summary_text"
                        && let Some(text) = part["text"].as_str().filter(|text| !text.is_empty())
                    {
                        if !reasoning_summary.is_empty() {
                            append_summary(&mut reasoning_summary, "\n\n");
                        }
                        append_summary(&mut reasoning_summary, text);
                    }
                }
            }
            _ => {}
        }
    }
    ensure!(
        completion.text.len() <= 256 * 1024 && completion.calls.len() <= 128,
        "model output exceeds limits"
    );
    if let (Some(input_tokens), Some(output_tokens)) = (
        response["usage"]["input_tokens"].as_u64(),
        response["usage"]["output_tokens"].as_u64(),
    ) {
        completion.usage = Some(Usage {
            input_tokens,
            output_tokens,
            cache_read_tokens: response["usage"]["input_tokens_details"]["cached_tokens"]
                .as_u64()
                .unwrap_or_default(),
            cache_write_tokens: 0,
        });
    }
    Ok(ModelReply {
        completion,
        reasoning_summary,
        fallback: None,
    })
}
