use serde_json::{Value, json};

use crate::config::Sampling;

use super::Protocol;

/// Write the configured sampling controls with each protocol's field names.
pub(super) fn apply(protocol: Protocol, body: &mut Value, sampling: &Sampling) {
    let (target, top_p, top_k) = match protocol {
        Protocol::GenerateContent => (&mut body["generationConfig"], "topP", "topK"),
        _ => (body, "top_p", "top_k"),
    };
    if let Some(temperature) = &sampling.temperature {
        target["temperature"] = json!(temperature);
    }
    if let Some(value) = &sampling.top_p {
        target[top_p] = json!(value);
    }
    if let Some(value) = sampling.top_k {
        target[top_k] = json!(value);
    }
    if let Some(seed) = sampling.seed {
        target["seed"] = json!(seed);
    }
}
