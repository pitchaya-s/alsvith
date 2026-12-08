use serde_json::Value;

use super::Protocol;

pub(in crate::provider) fn context_overflow(protocol: Protocol, error: &Value) -> bool {
    let message = error["message"].as_str().unwrap_or_default();
    match protocol {
        Protocol::Responses | Protocol::ChatCompletions => {
            error["code"] == "context_length_exceeded"
                || message.starts_with("Your input exceeds the context window of this model")
                || message.starts_with("This model's maximum context length is ")
                || message.starts_with("This endpoint's maximum context length is ")
        }
        Protocol::Messages => {
            error["type"] == "invalid_request_error" && message.starts_with("prompt is too long:")
        }
        Protocol::GenerateContent => {
            error["status"] == "INVALID_ARGUMENT"
                && message.starts_with("The input token count (")
                && message.contains(") exceeds the maximum number of tokens allowed")
        }
    }
}

pub(super) fn stream_error(event: &Value) -> Option<&Value> {
    if let Some(error) = event.get("error").filter(|error| !error.is_null()) {
        return Some(error);
    }
    match event["type"].as_str()? {
        "error" => Some(event),
        "response.failed" => event["response"]
            .get("error")
            .filter(|error| !error.is_null()),
        _ => None,
    }
}
