use alsvith_core::{Inference, Media, Message, ModelDelta};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use super::{Decoder, media_kind, result_text};

pub(super) fn is_complete(decoder: &Decoder) -> bool {
    match decoder.stop.as_deref() {
        Some("stop") => decoder.partial.is_empty(),
        Some("tool_calls") => decoder.terminal_frame && !decoder.partial.is_empty(),
        _ => false,
    }
}

pub(super) fn request(model: &str, inference: Inference<'_>) -> Value {
    let mut messages = vec![json!({"role":"system", "content": inference.instructions})];
    messages.extend(history(inference.history));
    let mut body = json!({
        "model":model, "stream":true, "messages":messages,
        "max_tokens":inference.max_output_tokens,
    });
    if !inference.tools.is_empty() {
        body["tools"] =
            json!(inference.tools.iter().map(|tool| json!({
            "type":"function", "function":{"name":tool.name, "description":tool.description,
            "parameters":tool.schema},
        })).collect::<Vec<_>>());
    }
    body
}

/// Chat Completions takes pictures and documents only in user messages, so the ones that tool
/// results carry follow the last result of their group in a user message of their own.
fn history(history: &[Message]) -> Vec<Value> {
    let mut messages = Vec::with_capacity(history.len());
    let mut attached = Vec::new();
    for (index, message) in history.iter().enumerate() {
        messages.push(message_json(message));
        if let Message::Tool { result } = message
            && !result.media.is_empty()
        {
            let kind = media_kind(&result.media);
            attached.push(json!({"type":"text","text":format!(
                "The {} call {} returned {}:",
                result.name,
                result.call_id,
                match result.media.len() {
                    1 => format!("this {kind}"),
                    count => format!("these {count} {kind}s"),
                }
            )}));
            attached.extend(media_parts(&result.media));
        }
        let group_ends = !matches!(history.get(index + 1), Some(Message::Tool { .. }));
        if group_ends && !attached.is_empty() {
            messages.push(json!({"role":"user","content":std::mem::take(&mut attached)}));
        }
    }
    messages
}

/// Content parts for pictures and documents, with documents numbered for their file names.
fn media_parts(media: &[Media]) -> impl Iterator<Item = Value> + '_ {
    let mut documents = 0;
    media.iter().map(move |media| {
        if media.is_document() {
            documents += 1;
            json!({"type":"file","file":{
                "filename":format!("document-{documents}.pdf"), "file_data":media.data_url(),
            }})
        } else {
            json!({"type":"image_url","image_url":{"url":media.data_url()}})
        }
    })
}

fn message_json(message: &Message) -> Value {
    match message {
        Message::User { text, media } if media.is_empty() => {
            json!({"role":"user","content":text})
        }
        Message::User { text, media } => {
            let mut content = vec![json!({"type":"text","text":text})];
            content.extend(media_parts(media));
            json!({"role":"user","content":content})
        }
        Message::Assistant { response } if response.calls.is_empty() => {
            json!({"role":"assistant","content":response.text})
        }
        Message::Assistant { response } => json!({
            "role":"assistant", "content":(!response.text.is_empty()).then_some(&response.text),
            "tool_calls":response.calls.iter().map(|call| json!({
                "id":call.id, "type":"function","function":{"name":call.name,"arguments":call.arguments.to_string()},
            })).collect::<Vec<_>>(),
        }),
        Message::Tool { result } => {
            json!({"role":"tool","tool_call_id":result.call_id,"content":result_text(result)})
        }
    }
}

impl Decoder {
    pub(super) fn push_chat(
        &mut self,
        value: &Value,
        emit: &mut impl FnMut(ModelDelta<'_>),
    ) -> Result<()> {
        self.input_tokens = value["usage"]["prompt_tokens"]
            .as_u64()
            .or(self.input_tokens);
        self.output_tokens = value["usage"]["completion_tokens"]
            .as_u64()
            .or(self.output_tokens);
        self.cache_read_tokens = value["usage"]["prompt_tokens_details"]["cached_tokens"]
            .as_u64()
            .or(self.cache_read_tokens);
        self.cache_write_tokens = value["usage"]["prompt_tokens_details"]["cache_write_tokens"]
            .as_u64()
            .or(self.cache_write_tokens);
        let Some(choice) = value["choices"].as_array().and_then(|items| items.first()) else {
            return Ok(());
        };
        if let Some(reason) = choice["finish_reason"].as_str() {
            self.stop = Some(reason.into());
        }
        let delta = &choice["delta"];
        ensure!(
            !self.structured || delta["refusal"].is_null(),
            "model declined structured output"
        );
        if let Some(text) = delta["content"].as_str() {
            self.text(text, emit);
        }
        for part in delta["tool_calls"].as_array().into_iter().flatten() {
            let index = part["index"]
                .as_u64()
                .context("missing streamed tool index")?;
            let call = self.partial.entry(index).or_default();
            if let Some(id) = part["id"].as_str()
                && call.id != id
            {
                call.id.push_str(id);
            }
            if let Some(name) = part["function"]["name"].as_str()
                && call.name != name
            {
                call.name.push_str(name);
            }
            if let Some(arguments) = part["function"]["arguments"].as_str() {
                call.arguments.push_str(arguments);
            }
            call.progress(index, emit);
        }
        Ok(())
    }
}
