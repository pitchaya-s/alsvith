//! Prompts a server offers. The terminal lists them as slash commands, and a chosen prompt's
//! messages become the text of a turn.

use std::{collections::BTreeMap, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

use super::protocol::{Connection, require_complete};
use crate::config::ToolFilter;

const MAX_PAGES: usize = 8;
const MAX_PROMPTS: usize = 128;
const MAX_ARGUMENTS: usize = 16;
const MAX_TEXT_CHARS: usize = 400;
const MAX_ARGUMENT_BYTES: usize = 16 * 1024;
/// The most prompt text a server may return for one turn.
pub const MAX_PROMPT_BYTES: usize = 256 * 1024;

/// A prompt as the server lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpPrompt {
    pub name: String,
    pub description: String,
    pub arguments: Vec<PromptArgument>,
}

/// A prompt offered as the slash command `/SERVER:PROMPT`.
#[derive(Clone, Debug)]
pub struct PromptCommand {
    pub command: String,
    pub server: String,
    /// The prompt's description and arguments, for the command menu.
    pub label: String,
    pub prompt: McpPrompt,
}

impl PromptCommand {
    pub(super) fn new(server: &str, prompt: &McpPrompt) -> Self {
        let description = if prompt.description.is_empty() {
            format!("Prompt from {server}")
        } else {
            prompt.description.clone()
        };
        let usage = usage(prompt);
        let label = if usage.is_empty() {
            description
        } else {
            format!("{description} · {usage}")
        };
        Self {
            command: format!("{server}:{}", prompt.name),
            server: server.to_owned(),
            label,
            prompt: prompt.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptArgument {
    pub name: String,
    pub description: String,
    pub required: bool,
}

/// Prompt names become part of a slash command, so they keep to a plain alphabet.
pub(crate) fn valid_prompt_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn plain(text: Option<&Value>) -> String {
    let text = text.and_then(Value::as_str).unwrap_or_default();
    let line: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    match line.char_indices().nth(MAX_TEXT_CHARS) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

fn prompt(item: &Value) -> Option<McpPrompt> {
    let name = item
        .get("name")?
        .as_str()
        .filter(|name| valid_prompt_name(name))?;
    let mut arguments = Vec::new();
    for argument in item
        .get("arguments")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let name = argument
            .get("name")?
            .as_str()
            .filter(|name| valid_prompt_name(name))?;
        if arguments
            .iter()
            .any(|known: &PromptArgument| known.name == name)
        {
            return None;
        }
        arguments.push(PromptArgument {
            name: name.to_owned(),
            description: plain(argument.get("description")),
            required: argument.get("required").and_then(Value::as_bool) == Some(true),
        });
    }
    (arguments.len() <= MAX_ARGUMENTS).then(|| McpPrompt {
        name: name.to_owned(),
        description: plain(item.get("description").or_else(|| item.get("title"))),
        arguments,
    })
}

/// Lists the prompts `filter` selects. A prompt with an unusable name or arguments is left out.
pub(super) async fn list(connection: &Connection, filter: &ToolFilter) -> Result<Vec<McpPrompt>> {
    let mut prompts: Vec<McpPrompt> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let params = cursor
            .take()
            .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
        let request = connection.request("prompts/list", None, params, HeaderMap::new())?;
        let page = connection
            .send(&request)
            .await?
            .into_result()
            .context("list MCP prompts")?;
        require_complete(&page, connection.is_current())?;
        let items = page
            .get("prompts")
            .and_then(Value::as_array)
            .context("invalid MCP prompt list")?;
        for item in items.iter().filter_map(prompt) {
            if filter.selects(&item.name) && !prompts.iter().any(|known| known.name == item.name) {
                prompts.push(item);
            }
        }
        ensure!(
            prompts.len() <= MAX_PROMPTS,
            "MCP server offers more than {MAX_PROMPTS} prompts. Narrow the server's prompts filter"
        );
        match page.get("nextCursor") {
            None | Some(Value::Null) => {
                prompts.sort_by(|left, right| left.name.cmp(&right.name));
                return Ok(prompts);
            }
            Some(value) => {
                let next = value
                    .as_str()
                    .filter(|next| !next.is_empty() && next.len() <= 1024)
                    .context("invalid MCP prompt list cursor")?;
                cursor = Some(next.to_owned());
            }
        }
    }
    bail!("MCP prompt list has too many pages")
}

/// Fetches a prompt and joins its messages into the text of one turn.
pub(super) async fn get(
    connection: &Connection,
    name: &str,
    arguments: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<String> {
    let request = connection.request(
        "prompts/get",
        Some(name),
        json!({"name": name, "arguments": arguments}),
        HeaderMap::new(),
    )?;
    let result = tokio::time::timeout(timeout, connection.send(&request))
        .await
        .context("MCP prompt request timed out")??
        .into_result()
        .context("get MCP prompt")?;
    require_complete(&result, connection.is_current())?;
    render(&result)
}

/// The text of a prompt's messages. Alsvith sends a prompt as one turn of yours, so a prompt
/// that speaks for the assistant or carries something other than text is refused.
pub(super) fn render(result: &Value) -> Result<String> {
    let messages = result
        .get("messages")
        .and_then(Value::as_array)
        .context("invalid MCP prompt result")?;
    let mut parts = Vec::new();
    for message in messages {
        ensure!(
            message.get("role").and_then(Value::as_str) == Some("user"),
            "the prompt speaks for the assistant"
        );
        let content = message
            .get("content")
            .context("invalid MCP prompt message")?;
        let text = match content.get("type").and_then(Value::as_str) {
            Some("text") => content.get("text").and_then(Value::as_str),
            Some("resource") => content.pointer("/resource/text").and_then(Value::as_str),
            _ => None,
        }
        .context("the prompt holds more than text")?;
        parts.push(text);
    }
    ensure!(!parts.is_empty(), "the prompt has no messages");
    let text = parts.join("\n\n");
    ensure!(
        text.len() <= MAX_PROMPT_BYTES,
        "the prompt is larger than {} KiB",
        MAX_PROMPT_BYTES / 1024
    );
    Ok(text)
}

/// Reads the words after the prompt command `/COMMAND` as its arguments.
///
/// `NAME=VALUE` sets an argument by name. Other words fill the remaining arguments in order,
/// and the last of them takes the rest of the line, so a prompt with one argument takes the
/// whole text. Double quotes keep spaces in a value.
pub fn parse_arguments(
    command: &str,
    prompt: &McpPrompt,
    text: &str,
) -> Result<BTreeMap<String, String>> {
    ensure!(
        text.len() <= MAX_ARGUMENT_BYTES,
        "prompt arguments are larger than {} KiB",
        MAX_ARGUMENT_BYTES / 1024
    );
    let mut values = BTreeMap::new();
    let mut rest = text.trim();
    let positional = |values: &BTreeMap<String, String>| {
        prompt
            .arguments
            .iter()
            .filter(|argument| !values.contains_key(&argument.name))
            .count()
    };
    while !rest.is_empty() {
        let (word, after) = next_word(rest)?;
        let named = word.split_once('=').filter(|(name, _)| {
            prompt
                .arguments
                .iter()
                .any(|argument| argument.name == *name)
        });
        if let Some((name, value)) = named {
            ensure!(
                values.insert(name.to_owned(), unquote(value)?).is_none(),
                "argument {name} is given twice"
            );
            rest = after;
            continue;
        }
        let Some(argument) = prompt
            .arguments
            .iter()
            .find(|argument| !values.contains_key(&argument.name))
        else {
            bail!("/{command} takes no more arguments");
        };
        if positional(&values) == 1 {
            values.insert(argument.name.clone(), unquote_whole(rest)?);
            break;
        }
        values.insert(argument.name.clone(), unquote(word)?);
        rest = after;
    }
    let missing: Vec<_> = prompt
        .arguments
        .iter()
        .filter(|argument| argument.required && !values.contains_key(&argument.name))
        .map(|argument| argument.name.as_str())
        .collect();
    ensure!(
        missing.is_empty(),
        "/{command} needs {}. Usage: /{command} {}",
        missing.join(", "),
        usage(prompt)
    );
    Ok(values)
}

/// A prompt's arguments as they are typed, such as `LANGUAGE [TOPIC]`.
pub fn usage(prompt: &McpPrompt) -> String {
    let mut words = Vec::new();
    words.extend(prompt.arguments.iter().map(|argument| {
        let name = argument.name.to_uppercase();
        if argument.required {
            name
        } else {
            format!("[{name}]")
        }
    }));
    words.join(" ")
}

fn next_word(text: &str) -> Result<(&str, &str)> {
    let mut quoted = false;
    for (index, character) in text.char_indices() {
        match character {
            '"' => quoted = !quoted,
            space if space.is_whitespace() && !quoted => {
                return Ok((&text[..index], text[index..].trim_start()));
            }
            _ => {}
        }
    }
    ensure!(!quoted, "a quoted prompt argument has no closing quote");
    Ok((text, ""))
}

fn unquote(word: &str) -> Result<String> {
    if let Some(inner) = word.strip_prefix('"') {
        let inner = inner
            .strip_suffix('"')
            .context("a quoted prompt argument has no closing quote")?;
        ensure!(
            !inner.contains('"'),
            "put each quoted prompt argument in its own word"
        );
        return Ok(inner.to_owned());
    }
    ensure!(
        !word.contains('"'),
        "quote a whole prompt argument, as in NAME=\"two words\""
    );
    Ok(word.to_owned())
}

/// The last argument takes the rest of the line as it is, unless the whole rest is quoted.
fn unquote_whole(rest: &str) -> Result<String> {
    if rest.starts_with('"')
        && rest.ends_with('"')
        && rest.len() > 1
        && next_word(rest)?.1.is_empty()
    {
        return unquote(rest);
    }
    Ok(rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn review() -> McpPrompt {
        prompt(&json!({
            "name": "review",
            "description": "Review   code\nchanges",
            "arguments": [
                {"name": "focus", "description": "What to look at", "required": true},
                {"name": "style"},
            ],
        }))
        .unwrap()
    }

    #[test]
    fn listed_prompts_keep_plain_names_and_one_line_descriptions() {
        let review = review();
        assert_eq!(review.description, "Review code changes");
        assert_eq!(review.arguments[0].description, "What to look at");
        assert!(review.arguments[0].required && !review.arguments[1].required);
        assert_eq!(usage(&review), "FOCUS [STYLE]");
        let command = PromptCommand::new("code", &review);
        assert_eq!(command.command, "code:review");
        assert_eq!(command.label, "Review code changes · FOCUS [STYLE]");
        let bare = PromptCommand::new("code", &prompt(&json!({"name": "hello"})).unwrap());
        assert_eq!(bare.label, "Prompt from code");
        for item in [
            json!({"name": "has space"}),
            json!({"name": ""}),
            json!({"name": "x", "arguments": [{"name": "a"}, {"name": "a"}]}),
            json!({"name": "x", "arguments": [{"name": "bad name"}]}),
        ] {
            assert!(prompt(&item).is_none(), "{item}");
        }
    }

    #[test]
    fn words_fill_arguments_in_order_and_the_last_takes_the_rest() {
        let review = review();
        let parse = |text| parse_arguments("code:review", &review, text);
        let values = parse("security terse and short").unwrap();
        assert_eq!(values["focus"], "security");
        assert_eq!(values["style"], "terse and short");
        let values = parse("style=\"very terse\" error handling").unwrap();
        assert_eq!(values["style"], "very terse");
        assert_eq!(values["focus"], "error handling");
        let values = parse("\"input checks\"").unwrap();
        assert_eq!(values["focus"], "input checks");
        assert!(!values.contains_key("style"));
        let error = parse("").unwrap_err().to_string();
        assert_eq!(
            error,
            "/code:review needs focus. Usage: /code:review FOCUS [STYLE]"
        );
        assert!(parse("focus=a focus=b").is_err());
        assert!(parse("\"unclosed").is_err());

        let single = prompt(&json!({"name": "ask", "arguments": [{"name": "q"}]})).unwrap();
        let values = parse_arguments("s:ask", &single, "what is \"this\" about?").unwrap();
        assert_eq!(values["q"], "what is \"this\" about?");
        let none = prompt(&json!({"name": "hello"})).unwrap();
        assert!(parse_arguments("s:hello", &none, "").unwrap().is_empty());
        let error = parse_arguments("s:hello", &none, "extra").unwrap_err();
        assert_eq!(error.to_string(), "/s:hello takes no more arguments");
    }

    #[test]
    fn a_prompt_becomes_one_turn_of_text() {
        let result = json!({"messages": [
            {"role": "user", "content": {"type": "text", "text": "Review the diff."}},
            {"role": "user", "content": {"type": "resource",
                "resource": {"uri": "file:///notes.md", "text": "Notes."}}},
        ]});
        assert_eq!(render(&result).unwrap(), "Review the diff.\n\nNotes.");
        for (messages, reason) in [
            (
                json!([{"role": "assistant", "content": {"type": "text", "text": "x"}}]),
                "assistant",
            ),
            (
                json!([{"role": "user", "content": {"type": "image", "data": "", "mimeType": "image/png"}}]),
                "more than text",
            ),
            (json!([]), "no messages"),
        ] {
            let error = render(&json!({"messages": messages}))
                .unwrap_err()
                .to_string();
            assert!(error.contains(reason), "{error}");
        }
    }
}
