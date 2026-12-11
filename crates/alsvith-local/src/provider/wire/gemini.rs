use std::collections::BTreeMap;

use alsvith_core::{Call, Inference, Message, ModelDelta};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

use super::{Decoder, add_block, required};

pub(super) fn is_complete(decoder: &Decoder) -> bool {
    decoder.stop.as_deref() == Some("STOP")
}

pub(super) fn request(inference: Inference<'_>) -> Value {
    let mut body = json!({
        "systemInstruction":{"parts":[{"text":inference.instructions}]},
        "contents":history(inference.history),
        "generationConfig":{"maxOutputTokens":inference.max_output_tokens},
    });
    if !inference.tools.is_empty() {
        body["tools"] = json!([{
            "functionDeclarations": inference.tools.iter().map(|tool| json!({
                "name":tool.name, "description":tool.description, "parametersJsonSchema":tool.schema,
            })).collect::<Vec<_>>(),
        }]);
    }
    body
}

fn history(history: &[Message]) -> Vec<Value> {
    let mut input = Vec::new();
    let mut call_ids = BTreeMap::new();
    for message in history {
        match message {
            Message::User { text, images } => {
                for image in images {
                    add_block(
                        &mut input,
                        "user",
                        "parts",
                        json!({"inlineData":{"mimeType":image.media_type, "data":image.data}}),
                    );
                }
                add_block(&mut input, "user", "parts", json!({"text":text}));
            }
            Message::Assistant { response } => {
                if !response.text.is_empty() {
                    add_block(&mut input, "model", "parts", json!({"text":response.text}));
                }
                call_ids.clear();
                for call in &response.calls {
                    let mut part = json!({"functionCall":{"name":call.name,"args":call.arguments}});
                    if let Some(native) = &call.continuation {
                        if let Some(id) = native.get("id").and_then(Value::as_str) {
                            part["functionCall"]["id"] = json!(id);
                            call_ids.insert(call.id.as_str(), id);
                        }
                        if let Some(signature) = native["signature"].as_str() {
                            part["thoughtSignature"] = json!(signature);
                        }
                    }
                    add_block(&mut input, "model", "parts", part);
                }
            }
            Message::Tool { result } => {
                let mut part = json!({"functionResponse":{"name":result.name,"response":{
                    "status":result.status, "output":result.content, "source":result.source,
                }}});
                if let Some(id) = call_ids.get(result.call_id.as_str()) {
                    part["functionResponse"]["id"] = json!(id);
                }
                if !result.images.is_empty() {
                    part["functionResponse"]["parts"] = json!(result.images.iter().map(|image| {
                        json!({"inlineData":{"mimeType":image.media_type, "data":image.data}})
                    }).collect::<Vec<_>>());
                }
                add_block(&mut input, "user", "parts", part);
            }
        }
    }
    input
}

impl Decoder {
    pub(super) fn push_gemini(
        &mut self,
        value: &Value,
        emit: &mut impl FnMut(ModelDelta<'_>),
    ) -> Result<()> {
        self.input_tokens = value["usageMetadata"]["promptTokenCount"]
            .as_u64()
            .or(self.input_tokens);
        self.output_tokens = value["usageMetadata"]["candidatesTokenCount"]
            .as_u64()
            .or(self.output_tokens);
        self.thought_tokens = value["usageMetadata"]["thoughtsTokenCount"]
            .as_u64()
            .or(self.thought_tokens);
        self.cache_read_tokens = value["usageMetadata"]["cachedContentTokenCount"]
            .as_u64()
            .or(self.cache_read_tokens);
        let Some(candidate) = value["candidates"]
            .as_array()
            .and_then(|candidates| candidates.first())
        else {
            return Ok(());
        };
        for part in candidate["content"]["parts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if part["thought"] == true {
                if let Some(text) = part["text"].as_str() {
                    self.summary(text, emit);
                }
                continue;
            }
            if let Some(text) = part["text"].as_str() {
                self.text(text, emit);
            }
            if let Some(call) = part.get("functionCall") {
                let id = call["id"].as_str();
                ensure!(
                    call.get("partialArgs").is_none() && call["willContinue"] != true,
                    "partial Gemini tool argument streaming is unsupported"
                );
                self.response.calls.push(Call {
                    id: id
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("gemini-{}", uuid::Uuid::new_v4())),
                    name: required(call, "name")?.into(),
                    arguments: call.get("args").cloned().unwrap_or_else(|| json!({})),
                    continuation: Some(json!({"id":id, "signature":part.get("thoughtSignature")})),
                });
            }
        }
        if let Some(reason) = candidate["finishReason"].as_str() {
            self.stop = Some(reason.into());
        }
        Ok(())
    }
}
