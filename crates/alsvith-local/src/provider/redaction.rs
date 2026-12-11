use alsvith_core::{ModelDelta, ModelReply, ModelSink};
use anyhow::{Result, ensure};
use serde_json::Value;

const REDACTED: &str = "[redacted]";

pub(super) fn clean_reply(
    mut reply: ModelReply,
    secrets: &[&str],
    structured: bool,
) -> Result<ModelReply> {
    for secret in secrets {
        reply = clean_reply_of(reply, secret, structured)?;
    }
    Ok(reply)
}

fn clean_reply_of(mut reply: ModelReply, secret: &str, structured: bool) -> Result<ModelReply> {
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
    secrets: &'a [&'a str],
    text: String,
    summary: String,
}

impl<'a> RedactingSink<'a> {
    pub(super) fn new(emit: ModelSink<'a>, secrets: &'a [&'a str]) -> Self {
        Self {
            emit,
            secrets,
            text: String::new(),
            summary: String::new(),
        }
    }

    pub(super) fn send(&mut self, delta: ModelDelta<'_>) {
        let secrets = self.secrets;
        if secrets.is_empty() {
            (self.emit)(delta);
            return;
        }
        match delta {
            ModelDelta::Text(text) => redact_delta(&mut self.text, text, secrets, |clean| {
                (self.emit)(ModelDelta::Text(clean));
            }),
            ModelDelta::ReasoningSummary(text) => {
                redact_delta(&mut self.summary, text, secrets, |clean| {
                    (self.emit)(ModelDelta::ReasoningSummary(clean));
                });
            }
            ModelDelta::ToolCallProgress {
                name,
                index,
                argument_bytes,
            } => (self.emit)(ModelDelta::ToolCallProgress {
                index,
                name: if secrets.iter().any(|secret| name.contains(secret)) {
                    ""
                } else {
                    name
                },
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

/// Passes on what cannot be the start of a secret, and holds back a tail that could be.
fn redact_delta(pending: &mut String, text: &str, secrets: &[&str], emit: impl FnOnce(&str)) {
    pending.push_str(text);
    for secret in secrets {
        if pending.contains(secret) {
            *pending = pending.replace(secret, REDACTED);
        }
    }
    let retained = secrets
        .iter()
        .filter_map(|secret| {
            (1..secret.len().min(pending.len() + 1))
                .rev()
                .find(|&len| secret.is_char_boundary(len) && pending.ends_with(&secret[..len]))
        })
        .max()
        .unwrap_or(0);
    let end = pending.len() - retained;
    if end > 0 {
        emit(&pending[..end]);
        pending.drain(..end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_secret_is_hidden_even_when_split_across_deltas() {
        let mut shown = String::new();
        {
            let mut emit = |delta: ModelDelta<'_>| {
                if let ModelDelta::Text(text) = delta {
                    shown.push_str(text);
                }
            };
            let secrets = ["provider-key", "gateway-key"];
            let mut sink = RedactingSink::new(Box::new(&mut emit), &secrets);
            for delta in ["keys: provider-", "key and gate", "way-key, gate"] {
                sink.send(ModelDelta::Text(delta));
            }
            sink.finish();
        }
        assert_eq!(shown, "keys: [redacted] and [redacted], gate");
    }
}
