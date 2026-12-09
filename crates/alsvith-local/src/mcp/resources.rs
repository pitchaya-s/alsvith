//! Resources a server offers. The terminal offers them as `@` mentions, and a chosen resource's
//! text joins the draft.

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use reqwest::header::HeaderMap;
use serde_json::{Value, json};

use super::protocol::{Connection, require_complete};

const MAX_PAGES: usize = 8;
const MAX_RESOURCES: usize = 256;
const MAX_URI_BYTES: usize = 2048;
const MAX_TEXT_CHARS: usize = 200;
/// The most text one resource may add to a draft.
pub const MAX_RESOURCE_BYTES: usize = 128 * 1024;

/// A resource as the server lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpResource {
    pub uri: String,
    /// The name to mention it by, unique within its server.
    pub name: String,
    pub description: String,
}

/// A resource offered as the mention `@SERVER:NAME`.
#[derive(Clone, Debug)]
pub struct ResourceMention {
    pub mention: String,
    pub server: String,
    pub resource: McpResource,
}

impl ResourceMention {
    pub(super) fn new(server: &str, resource: &McpResource) -> Self {
        Self {
            mention: format!("{server}:{}", resource.name),
            server: server.to_owned(),
            resource: resource.clone(),
        }
    }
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

/// A mention name keeps to letters, digits and `_.-/`, so that it is one word in a draft.
fn mention_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|character| {
            if character.is_alphanumeric() || "_.-/".contains(character) {
                character
            } else {
                '-'
            }
        })
        .collect();
    let name = name.trim_matches('-');
    match name.char_indices().nth(64) {
        Some((cut, _)) => name[..cut].to_owned(),
        None => name.to_owned(),
    }
}

fn resource(item: &Value) -> Option<McpResource> {
    let uri = item
        .get("uri")?
        .as_str()
        .filter(|uri| !uri.is_empty() && uri.len() <= MAX_URI_BYTES)?;
    if uri.chars().any(char::is_control) {
        return None;
    }
    let name = item.get("name").and_then(Value::as_str).unwrap_or(uri);
    let name = mention_name(name);
    (!name.is_empty()).then(|| McpResource {
        uri: uri.to_owned(),
        name,
        description: plain(item.get("description").or_else(|| item.get("title"))),
    })
}

/// Lists the server's resources. A resource without a usable address is left out, and a name
/// that another resource already uses gets a number.
pub(super) async fn list(connection: &Connection) -> Result<Vec<McpResource>> {
    let mut resources: Vec<McpResource> = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..MAX_PAGES {
        let params = cursor
            .take()
            .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
        let request = connection.request("resources/list", None, params, HeaderMap::new())?;
        let page = connection
            .send(&request)
            .await?
            .into_result()
            .context("list MCP resources")?;
        require_complete(&page, connection.is_current())?;
        let items = page
            .get("resources")
            .and_then(Value::as_array)
            .context("invalid MCP resource list")?;
        for mut item in items.iter().filter_map(resource) {
            if resources.iter().any(|known| known.uri == item.uri) {
                continue;
            }
            let base = item.name.clone();
            let mut copy = 1;
            while resources.iter().any(|known| known.name == item.name) {
                copy += 1;
                item.name = format!("{base}-{copy}");
            }
            resources.push(item);
        }
        ensure!(
            resources.len() <= MAX_RESOURCES,
            "MCP server offers more than {MAX_RESOURCES} resources. Set resources = false for the server"
        );
        match page.get("nextCursor") {
            None | Some(Value::Null) => {
                resources.sort_by(|left, right| left.name.cmp(&right.name));
                return Ok(resources);
            }
            Some(value) => {
                let next = value
                    .as_str()
                    .filter(|next| !next.is_empty() && next.len() <= 1024)
                    .context("invalid MCP resource list cursor")?;
                cursor = Some(next.to_owned());
            }
        }
    }
    bail!("MCP resource list has too many pages")
}

/// Reads a resource and returns its text.
pub(super) async fn read(connection: &Connection, uri: &str, timeout: Duration) -> Result<String> {
    let request = connection.request(
        "resources/read",
        Some(uri),
        json!({"uri": uri}),
        HeaderMap::new(),
    )?;
    let result = tokio::time::timeout(timeout, connection.send(&request))
        .await
        .context("MCP resource request timed out")??
        .into_result()
        .context("read MCP resource")?;
    require_complete(&result, connection.is_current())?;
    render(&result)
}

/// The text of a resource's contents. Binary contents are refused, since a draft holds text.
pub(super) fn render(result: &Value) -> Result<String> {
    let contents = result
        .get("contents")
        .and_then(Value::as_array)
        .context("invalid MCP resource result")?;
    let mut parts = Vec::new();
    for content in contents {
        let text = content
            .get("text")
            .and_then(Value::as_str)
            .context("the resource is not text")?;
        parts.push(text);
    }
    ensure!(!parts.is_empty(), "the resource is empty");
    let text = parts.join("\n\n");
    ensure!(
        text.len() <= MAX_RESOURCE_BYTES,
        "the resource is larger than {} KiB",
        MAX_RESOURCE_BYTES / 1024
    );
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listed_resources_get_a_mention_name_from_their_name_or_address() {
        let listed = resource(&json!({
            "uri": "file:///srv/notes/plan.md",
            "name": "Release plan (draft)",
            "description": "The plan\nfor the release",
        }))
        .unwrap();
        assert_eq!(listed.name, "Release-plan--draft");
        assert_eq!(listed.description, "The plan for the release");
        let unnamed = resource(&json!({"uri": "db://tables/users"})).unwrap();
        assert_eq!(unnamed.name, "db-//tables/users");
        assert!(resource(&json!({"name": "no address"})).is_none());
        assert!(resource(&json!({"uri": "a\u{7}b"})).is_none());
        let mention = ResourceMention::new("docs", &listed);
        assert_eq!(mention.mention, "docs:Release-plan--draft");
    }

    #[test]
    fn a_resource_is_read_as_text() {
        let text = render(&json!({"contents": [
            {"uri": "a", "text": "first"},
            {"uri": "b", "mimeType": "text/plain", "text": "second"},
        ]}))
        .unwrap();
        assert_eq!(text, "first\n\nsecond");
        for (result, reason) in [
            (
                json!({"contents": [{"uri": "a", "blob": "AAAA"}]}),
                "not text",
            ),
            (json!({"contents": []}), "empty"),
            (json!({}), "invalid MCP resource result"),
        ] {
            let error = render(&result).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
        let large = json!({"contents": [{"uri": "a", "text": "x".repeat(MAX_RESOURCE_BYTES + 1)}]});
        assert!(
            render(&large)
                .unwrap_err()
                .to_string()
                .contains("larger than")
        );
    }
}
