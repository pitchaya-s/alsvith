use alsvith_core::{Inference, Message, ModelDelta};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use super::{Decoder, PartialCall, add_block, required, result_text};

mod content;
pub(super) use content::Content;

pub(super) fn is_complete(decoder: &Decoder) -> bool {
    decoder.terminal_frame
        && match decoder.stop.as_deref() {
            Some("end_turn" | "stop_sequence") => decoder.partial.is_empty(),
            Some("tool_use") => {
                !decoder.partial.is_empty() && decoder.partial.values().all(|block| block.closed)
            }
            _ => false,
        }
}

pub(super) fn request(model: &str, inference: Inference<'_>, cache: bool) -> Result<Value> {
    let mut body = json!({
        "model":model, "stream":true, "system":inference.instructions,
        "max_tokens":inference.max_output_tokens, "messages":history(inference.history)?,
    });
    if !inference.tools.is_empty() {
        body["tools"] = json!(
            inference
                .tools
                .iter()
                .map(|tool| json!({
                    "name":tool.name, "description":tool.description, "input_schema":tool.schema
                }))
                .collect::<Vec<_>>()
        );
    }
    if cache {
        mark_cache_points(&mut body);
    }
    Ok(body)
}

/// Ask the provider to reuse the unchanged start of this request on the next one.
///
/// Tools render before the system prompt, so a marker on the system block covers both and
/// stays valid across conversations. A second marker on the newest block lets the next
/// step or turn read this whole conversation at the cached rate.
fn mark_cache_points(body: &mut Value) {
    let marker = json!({"type":"ephemeral"});
    match body["system"].as_str().filter(|text| !text.is_empty()) {
        Some(text) => {
            body["system"] = json!([{"type":"text", "text":text, "cache_control":marker}]);
        }
        None => {
            if let Some(tool) = body["tools"]
                .as_array_mut()
                .and_then(|tools| tools.last_mut())
            {
                tool["cache_control"] = marker.clone();
            }
        }
    }
    let newest = body["messages"]
        .as_array_mut()
        .and_then(|messages| messages.last_mut())
        .and_then(|message| message["content"].as_array_mut())
        .and_then(|blocks| blocks.last_mut());
    if let Some(block) = newest {
        let cacheable = match block["type"].as_str() {
            // The provider rejects a marker on an empty text block.
            Some("text") => block["text"].as_str().is_some_and(|text| !text.is_empty()),
            Some("tool_result" | "tool_use") => true,
            _ => false,
        };
        if cacheable {
            block["cache_control"] = marker;
        }
    }
}

fn history(history: &[Message]) -> Result<Vec<Value>> {
    let mut input = Vec::new();
    for message in history {
        match message {
            Message::User { text, images } => {
                // Pictures go before the words that ask about them.
                for image in images {
                    add_block(
                        &mut input,
                        "user",
                        "content",
                        json!({"type":"image", "source":{
                            "type":"base64", "media_type":image.media_type, "data":image.data,
                        }}),
                    );
                }
                add_block(
                    &mut input,
                    "user",
                    "content",
                    json!({"type":"text", "text":text}),
                );
            }
            Message::Assistant { response } => {
                if let Some(blocks) = content::assistant_blocks(&response.calls)? {
                    for block in blocks {
                        add_block(&mut input, "assistant", "content", block);
                    }
                    continue;
                }
                if !response.text.is_empty() {
                    add_block(
                        &mut input,
                        "assistant",
                        "content",
                        json!({"type":"text", "text":response.text}),
                    );
                }
                for call in &response.calls {
                    add_block(&mut input, "assistant", "content", content::tool_use(call));
                }
            }
            Message::Tool { result } => {
                let text = result_text(result);
                let content = if result.images.is_empty() {
                    json!(text)
                } else {
                    let mut blocks = vec![json!({"type":"text", "text":text})];
                    blocks.extend(result.images.iter().map(|image| {
                        json!({"type":"image", "source":{
                            "type":"base64", "media_type":image.media_type, "data":image.data,
                        }})
                    }));
                    json!(blocks)
                };
                add_block(
                    &mut input,
                    "user",
                    "content",
                    json!({
                        "type":"tool_result", "tool_use_id":result.call_id, "content":content,
                        "is_error":result.status != alsvith_core::Status::Completed,
                    }),
                );
            }
        }
    }
    Ok(input)
}

impl Decoder {
    pub(super) fn push_anthropic(
        &mut self,
        value: &Value,
        emit: &mut impl FnMut(ModelDelta<'_>),
    ) -> Result<()> {
        let event = value["type"].as_str().unwrap_or_default();
        if event == "content_block_start"
            && let Some(index) = value["index"].as_u64()
        {
            let block = &value["content_block"];
            self.output_started |= matches!(
                block["type"].as_str(),
                Some("thinking" | "redacted_thinking")
            );
            self.anthropic_content.start(index, block)?;
        }
        match event {
            "message_start" => {
                self.messages_usage(&value["message"]["usage"]);
            }
            "content_block_start" if value["content_block"]["type"] == "tool_use" => {
                let index = value["index"]
                    .as_u64()
                    .context("missing streamed block index")?;
                let block = &value["content_block"];
                ensure!(
                    !self.partial.contains_key(&index),
                    "duplicate streamed block index"
                );
                let call = PartialCall {
                    id: required(block, "id")?.into(),
                    name: required(block, "name")?.into(),
                    initial: block.get("input").cloned(),
                    ..PartialCall::default()
                };
                call.progress(index, emit);
                self.partial.insert(index, call);
            }
            "content_block_start" if value["content_block"]["type"] == "text" => {
                if let Some(text) = value["content_block"]["text"].as_str() {
                    self.text(text, emit);
                }
            }
            "content_block_start" if value["content_block"]["type"] == "thinking" => {
                if !self.reasoning_summary.is_empty() {
                    self.summary("\n\n", emit);
                }
                if let Some(thinking) = value["content_block"]["thinking"].as_str() {
                    self.summary(thinking, emit);
                }
            }
            "content_block_delta" if value["delta"]["type"] == "text_delta" => {
                let text = required(&value["delta"], "text")?;
                if let Some(index) = value["index"].as_u64() {
                    self.anthropic_content.text(index, text);
                }
                self.text(text, emit);
            }
            "content_block_delta" if value["delta"]["type"] == "thinking_delta" => {
                let index = value["index"]
                    .as_u64()
                    .context("missing thinking block index")?;
                let text = required(&value["delta"], "thinking")?;
                self.anthropic_content.thinking(index, text)?;
                self.summary(text, emit);
            }
            "content_block_delta" if value["delta"]["type"] == "signature_delta" => {
                let index = value["index"]
                    .as_u64()
                    .context("missing thinking block index")?;
                self.anthropic_content
                    .signature(index, required(&value["delta"], "signature")?)?;
            }
            "content_block_delta" if value["delta"]["type"] == "input_json_delta" => {
                let ix = value["index"]
                    .as_u64()
                    .context("missing streamed block index")?;
                let call = self
                    .partial
                    .get_mut(&ix)
                    .filter(|block| !block.closed)
                    .context("tool block is not open")?;
                call.arguments
                    .push_str(required(&value["delta"], "partial_json")?);
                call.progress(ix, emit);
            }
            "content_block_stop" => {
                if let Some(index) = value["index"].as_u64()
                    && let Some(block) = self.partial.get_mut(&index)
                {
                    block.closed = true;
                }
            }
            "message_delta" => {
                self.stop = value["delta"]["stop_reason"]
                    .as_str()
                    .map(str::to_owned)
                    .or(self.stop.take());
                self.messages_usage(&value["usage"]);
            }
            "message_stop" => self.terminal_frame = true,
            "error" => bail!("model stream returned an error"),
            _ => {}
        }
        Ok(())
    }

    fn messages_usage(&mut self, usage: &Value) {
        self.input_tokens = usage["input_tokens"].as_u64().or(self.input_tokens);
        self.output_tokens = usage["output_tokens"].as_u64().or(self.output_tokens);
        self.cache_read_tokens = usage["cache_read_input_tokens"]
            .as_u64()
            .or(self.cache_read_tokens);
        self.cache_write_tokens = usage["cache_creation_input_tokens"]
            .as_u64()
            .or(self.cache_write_tokens);
    }
}
