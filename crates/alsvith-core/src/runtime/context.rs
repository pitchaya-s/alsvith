use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{
    ContextCheckpoint, Message, RecordedMessage, ToolResult, model::encoded_bytes,
    tools::valid_call_ids,
};

use super::compaction::checkpoint_message;

pub(super) mod turn;

const EXCERPT_NOTE: &str =
    "\n[Tool output shortened for model context. See the full result in the session.]";

/// Controls how tool output is represented when the active turn exceeds the input budget.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolResultContext {
    #[default]
    Excerpt,
    Full,
}

/// Projects resumed history into complete, ordered call/result groups.
pub(super) fn settled_history(history: Vec<RecordedMessage>) -> (Vec<RecordedMessage>, usize) {
    let original_len = history.len();
    let mut settled = Vec::with_capacity(original_len);
    let mut messages = history.into_iter();
    while let Some(message) = messages.next() {
        match &message.message {
            Message::User { .. } => settled.push(message),
            Message::Assistant { response } if !settled.is_empty() && response.calls.is_empty() => {
                settled.push(message);
            }
            Message::Assistant { response } if !settled.is_empty() => {
                let results = messages
                    .as_slice()
                    .iter()
                    .take_while(|message| matches!(message.message, Message::Tool { .. }));
                let count = results.clone().count();
                let complete = count == response.calls.len()
                    && valid_call_ids(&response.calls)
                    && response.calls.iter().zip(results).all(|(call, message)| {
                        matches!(&message.message, Message::Tool { result }
                            if result.call_id == call.id && result.name == call.name)
                    });
                let results = messages.by_ref().take(count);
                if complete {
                    settled.push(message);
                    settled.extend(results);
                } else {
                    results.for_each(drop);
                }
            }
            _ => {}
        }
    }
    let omitted = original_len - settled.len();
    (settled, omitted)
}

pub(super) struct FittedContext {
    pub omitted: usize,
    pub encoded_bytes: usize,
    pub excerpted_tool_results: usize,
    pub checkpoint_through_sequence: Option<i64>,
    rewritten: Option<Vec<Message>>,
}

impl FittedContext {
    fn messages<'a>(&'a self, history: &'a [Message]) -> &'a [Message] {
        self.rewritten
            .as_deref()
            .unwrap_or(&history[self.omitted..])
    }
}

pub(super) fn fit(
    history: &[Message],
    active_start: usize,
    max_bytes: usize,
    tool_results: ToolResultContext,
) -> Result<Option<FittedContext>> {
    let mut total = 2;
    let mut fitted = None;
    for (index, message) in history.iter().enumerate().rev() {
        let separator = usize::from(index + 1 < history.len());
        total += encoded_bytes(message)? + separator;
        if total > max_bytes {
            break;
        }
        if index <= active_start && matches!(message, Message::User { .. }) {
            fitted = Some(FittedContext {
                omitted: index,
                rewritten: None,
                encoded_bytes: total,
                excerpted_tool_results: 0,
                checkpoint_through_sequence: None,
            });
        }
    }
    if fitted.is_some() || tool_results == ToolResultContext::Full {
        return Ok(fitted);
    }
    let Some(active) = history.get(active_start..) else {
        return Ok(None);
    };
    if !matches!(active.first(), Some(Message::User { .. })) {
        return Ok(None);
    }
    fit_active_turn(active, active_start, max_bytes)
}

pub(super) fn fit_with_checkpoint(
    history: &[Message],
    active_start: usize,
    max_bytes: usize,
    tool_results: ToolResultContext,
    checkpoint: Option<&ContextCheckpoint>,
) -> Result<Option<FittedContext>> {
    if let Some(checkpoint) = checkpoint {
        let message = checkpoint_message(checkpoint)?;
        let bytes = encoded_bytes(&message)? + 1;
        if let Some(remaining) = max_bytes.checked_sub(bytes)
            && let Some(mut fitted) = fit(history, active_start, remaining, tool_results)?
        {
            let start = fitted.omitted;
            fitted
                .rewritten
                .get_or_insert_with(|| history[start..].to_vec())
                .insert(0, message);
            fitted.encoded_bytes += bytes;
            fitted.checkpoint_through_sequence = Some(checkpoint.through_sequence);
            return Ok(Some(fitted));
        }
    }
    fit(history, active_start, max_bytes, tool_results)
}

/// Shortens observations from oldest to newest, keeping the prompt and tool protocol intact.
fn fit_active_turn(
    active: &[Message],
    omitted: usize,
    max_bytes: usize,
) -> Result<Option<FittedContext>> {
    let mut bytes = encoded_bytes(active)?;
    let mut messages = Vec::with_capacity(active.len());
    let mut excerpted_tool_results = 0;
    let note_bytes = encoded_bytes(EXCERPT_NOTE)? - 2;
    for message in active {
        let excess = bytes.saturating_sub(max_bytes);
        if let Message::Tool { result } = message
            && excess > 0
            && let Some((content, saved)) = excerpt(&result.content, note_bytes, excess)?
        {
            messages.push(Message::Tool {
                result: ToolResult {
                    call_id: result.call_id.clone(),
                    name: result.name.clone(),
                    status: result.status,
                    source: result.source.clone(),
                    content,
                },
            });
            bytes -= saved;
            excerpted_tool_results += 1;
        } else {
            messages.push(message.clone());
        }
    }
    Ok((bytes <= max_bytes).then_some(FittedContext {
        omitted,
        rewritten: Some(messages),
        encoded_bytes: bytes,
        excerpted_tool_results,
        checkpoint_through_sequence: None,
    }))
}

fn excerpt(content: &str, note_bytes: usize, excess: usize) -> Result<Option<(String, usize)>> {
    let original_bytes = encoded_bytes(content)? - 2;
    if original_bytes <= note_bytes {
        return Ok(None);
    }
    let allowance = original_bytes.saturating_sub(note_bytes + excess);
    // Search over byte offsets, measuring only valid UTF-8 prefixes including JSON escapes.
    let mut low = 0;
    let mut high = allowance.min(content.len());
    while low < high {
        let mid = low + (high - low).div_ceil(2);
        let prefix = &content[..content.floor_char_boundary(mid)];
        if encoded_bytes(prefix)? - 2 <= allowance {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let prefix = &content[..content.floor_char_boundary(low)];
    let saved = original_bytes - note_bytes - (encoded_bytes(prefix)? - 2);
    let mut excerpt = String::with_capacity(prefix.len() + EXCERPT_NOTE.len());
    excerpt.push_str(prefix);
    excerpt.push_str(EXCERPT_NOTE);
    Ok(Some((excerpt, saved)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{Call, Completion, Status};

    use super::*;

    #[test]
    fn a_steering_message_does_not_make_the_original_prompt_discardable() -> Result<()> {
        let history = [
            Message::User {
                text: "Original prompt".repeat(100),
            },
            Message::Assistant {
                response: Completion {
                    text: "Initial draft".into(),
                    ..Completion::default()
                },
            },
            Message::User {
                text: "Use one sentence.".into(),
            },
        ];
        assert!(fit(&history, 0, 512, ToolResultContext::Excerpt)?.is_none());
        let fitted = fit(&history, 0, 4096, ToolResultContext::Excerpt)?.unwrap();
        assert_eq!(fitted.messages(&history).len(), 3);
        Ok(())
    }

    #[test]
    fn excerpts_prioritize_recent_observations_and_keep_tool_group_order() -> Result<()> {
        let calls = ["older", "newer"].map(|id| Call {
            id: id.into(),
            name: "files_read".into(),
            arguments: json!({"path": format!("{id}.txt")}),
            continuation: Some(json!("provider metadata")),
        });
        let result = |id: &str| Message::Tool {
            result: ToolResult {
                call_id: id.into(),
                name: "files_read".into(),
                status: Status::Completed,
                content: format!("{id} 雪 \"quoted\" \\ details\n").repeat(40),
                source: Some(format!("{id}.txt")),
            },
        };
        let history = vec![
            Message::User {
                text: "Prior turn".into(),
            },
            Message::User {
                text: "Compare the files".into(),
            },
            Message::Assistant {
                response: Completion {
                    calls: calls.into(),
                    ..Completion::default()
                },
            },
            result("older"),
            result("newer"),
        ];
        let limit = encoded_bytes(&history[1..])? - 421;
        let fitted = fit(&history, 1, limit, ToolResultContext::Excerpt)?.unwrap();
        assert_eq!(fitted.omitted, 1);
        assert_eq!(fitted.excerpted_tool_results, 1);
        assert!(fitted.encoded_bytes <= limit);
        assert_eq!(
            fitted.encoded_bytes,
            encoded_bytes(fitted.messages(&history))?
        );
        let original = serde_json::to_value(&history[1..])?;
        let mut projected = serde_json::to_value(fitted.messages(&history))?;
        let old_output = projected[2]["result"]["content"].as_str().unwrap();
        let prefix = old_output.strip_suffix(EXCERPT_NOTE).unwrap();
        assert!(!prefix.is_empty());
        assert!(
            original[2]["result"]["content"]
                .as_str()
                .unwrap()
                .starts_with(prefix)
        );
        projected[2]["result"]["content"] = original[2]["result"]["content"].clone();
        assert_eq!(projected, original);
        Ok(())
    }
}
