use alsvith_core::{ModelDelta, ModelReply, ModelSink};
use anyhow::{Result, ensure};
use serde_json::Value;

const REDACTED: &str = "[redacted]";

pub(super) fn clean_reply(
    mut reply: ModelReply,
    secret: Option<&str>,
    structured: bool,
) -> Result<ModelReply> {
    let Some(secret) = secret else {
        return Ok(reply);
    };
    let completion = &mut reply.completion;
    ensure!(
        !completion
            .calls
            .iter()
            .filter_map(|call| call.continuation.as_ref())
            .filter_map(|native| native["anthropic_content"].as_array())
            .flatten()
            .any(|block| ["thinking", "signature", "data"]
                .iter()
                .filter_map(|field| block[*field].as_str())
                .any(|value| value.contains(secret))),
        "provider returned a credential in signed thinking state"
    );
    // Normalize escaped JSON strings before validating structured answers.
    if structured
        && completion.calls.is_empty()
        && let Ok(mut payload) = serde_json::from_str(&completion.text)
    {
        redact(&mut payload, secret);
        completion.text = serde_json::to_string(&payload)?;
    }
    let mut value = serde_json::to_value(&*completion)?;
    redact(&mut value, secret);
    *completion = serde_json::from_value(value)?;
    if reply.reasoning_summary.contains(secret) {
        reply.reasoning_summary = reply.reasoning_summary.replace(secret, REDACTED);
    }
    Ok(reply)
}

fn redact(value: &mut Value, secret: &str) {
    match value {
        Value::String(text) if text.contains(secret) => *text = text.replace(secret, REDACTED),
        Value::Array(items) => items.iter_mut().for_each(|item| redact(item, secret)),
        Value::Object(fields) => {
            for (mut name, mut item) in std::mem::take(fields) {
                if name.contains(secret) {
                    name = name.replace(secret, REDACTED);
                }
                redact(&mut item, secret);
                fields.insert(name, item);
            }
        }
        _ => {}
    }
}

pub(super) struct RedactingSink<'a> {
    emit: ModelSink<'a>,
    secret: Option<&'a str>,
    text: String,
    summary: String,
}

impl<'a> RedactingSink<'a> {
    pub(super) fn new(emit: ModelSink<'a>, secret: Option<&'a str>) -> Self {
        Self {
            emit,
            secret,
            text: String::new(),
            summary: String::new(),
        }
    }

    pub(super) fn send(&mut self, delta: ModelDelta<'_>) {
        let Some(secret) = self.secret else {
            (self.emit)(delta);
            return;
        };
        match delta {
            ModelDelta::Text(text) => redact_delta(&mut self.text, text, secret, |clean| {
                (self.emit)(ModelDelta::Text(clean));
            }),
            ModelDelta::ReasoningSummary(text) => {
                redact_delta(&mut self.summary, text, secret, |clean| {
                    (self.emit)(ModelDelta::ReasoningSummary(clean));
                });
            }
            ModelDelta::ToolCallProgress {
                name,
                index,
                argument_bytes,
            } => (self.emit)(ModelDelta::ToolCallProgress {
                index,
                name: if name.contains(secret) { "" } else { name },
                argument_bytes,
            }),
        }
    }

    pub(super) fn finish(self) {
        let mut emit = self.emit;
        if !self.summary.is_empty() {
            emit(ModelDelta::ReasoningSummary(&self.summary));
        }
        if !self.text.is_empty() {
            emit(ModelDelta::Text(&self.text));
        }
    }
}

fn redact_delta(pending: &mut String, text: &str, secret: &str, emit: impl FnOnce(&str)) {
    pending.push_str(text);
    if pending.contains(secret) {
        *pending = pending.replace(secret, REDACTED);
    }
    let retained = (1..secret.len().min(pending.len() + 1))
        .rev()
        .find(|&len| secret.is_char_boundary(len) && pending.ends_with(&secret[..len]))
        .unwrap_or(0);
    let end = pending.len() - retained;
    if end > 0 {
        emit(&pending[..end]);
        pending.drain(..end);
    }
}
