//! Searching the web through a configured search service.

use std::{fmt::Write, sync::Arc, time::Duration};

use alsvith_core::{Action, ActionContext, ActionResult, ApprovalSubject, Effect, Plan, ToolSpec};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::{Client, header};
use serde::Deserialize;
use serde_json::{Value, json};
use url::Url;

use crate::config::{MAX_SEARCH_RESULTS, SearchProvider, WebSearch};

pub(crate) const SEARCH_TOOL: &str = "web_search";
const MAX_QUERY_CHARS: usize = 400;
const MAX_RESPONSE: usize = 512 * 1024;
const MAX_SNIPPET_CHARS: usize = 600;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    #[serde(default)]
    results: Option<u8>,
}

pub(super) fn specification() -> ToolSpec {
    ToolSpec {
        name: SEARCH_TOOL.into(),
        description: "Ask to search the web. Returns titles, links and snippets. Read a result with web_fetch.".into(),
        needs_operator: false,
        schema: json!({
            "type":"object",
            "properties":{
                "query":{"type":"string","maxLength":MAX_QUERY_CHARS},
                "results":{"type":"integer","minimum":1,"maximum":MAX_SEARCH_RESULTS},
            },
            "required":["query"],
            "additionalProperties":false,
        }),
    }
}

pub(super) fn prepare(arguments: Value, settings: Arc<WebSearch>) -> Result<Box<dyn Action>> {
    let request: Search = super::arguments(arguments)?;
    let query = request.query.trim().to_owned();
    ensure!(
        !query.is_empty()
            && query.chars().count() <= MAX_QUERY_CHARS
            && !query.chars().any(char::is_control),
        "a search query needs 1 to {MAX_QUERY_CHARS} characters on one line"
    );
    let results = request.results.unwrap_or(settings.results);
    ensure!(
        (1..=MAX_SEARCH_RESULTS).contains(&results),
        "a search returns 1 to {MAX_SEARCH_RESULTS} results"
    );
    let provider = settings.provider.context("web search is not configured")?;
    let endpoint = settings.endpoint_url()?;
    let host = endpoint.host_str().unwrap_or_default().to_owned();
    let plan = Plan {
        effect: Effect::PublicFetch,
        target: format!("{} search: {query}", provider.label()),
        preview: format!(
            "Send this query to {host}. Result titles, links and snippets may be sent to the selected model."
        ),
    };
    Ok(Box::new(SearchAction {
        query,
        results,
        provider,
        endpoint,
        settings,
        plan,
    }))
}

struct SearchAction {
    query: String,
    results: u8,
    provider: SearchProvider,
    endpoint: Url,
    settings: Arc<WebSearch>,
    plan: Plan,
}

struct Found {
    title: String,
    url: String,
    snippet: String,
}

impl SearchAction {
    async fn search(&self) -> Result<String> {
        let credential = match self.settings.credential.clone() {
            Some(reference) => Some(
                tokio::task::spawn_blocking(move || crate::credentials::resolve(&reference))
                    .await??,
            ),
            None => None,
        };
        let mut client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8));
        if self.endpoint.scheme() == "https" {
            client = client.https_only(true);
        }
        let client = client.build()?;
        let with_query = |pairs: &[(&str, &str)]| {
            let mut url = self.endpoint.clone();
            url.query_pairs_mut().extend_pairs(pairs);
            url
        };
        let request = match self.provider {
            SearchProvider::Brave => client
                .get(with_query(&[
                    ("q", &self.query),
                    ("count", &self.results.to_string()),
                ]))
                .header("X-Subscription-Token", credential.as_deref().unwrap_or("")),
            SearchProvider::Tavily => client
                .post(self.endpoint.clone())
                .bearer_auth(credential.as_deref().unwrap_or(""))
                .json(&json!({"query": self.query, "max_results": self.results})),
            SearchProvider::Searxng => {
                let request = client.get(with_query(&[("q", &self.query), ("format", "json")]));
                match credential.as_deref() {
                    Some(token) => request.bearer_auth(token),
                    None => request,
                }
            }
        };
        let response = request
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("the search request failed"))?;
        let status = response.status();
        ensure!(
            status.is_success(),
            "{} returned HTTP {status}",
            self.provider.label()
        );
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk =
                chunk.map_err(|_| anyhow::anyhow!("the search response was interrupted"))?;
            ensure!(
                body.len() + chunk.len() <= MAX_RESPONSE,
                "the search response is larger than 512 KiB"
            );
            body.extend_from_slice(&chunk);
        }
        let reply: Value = serde_json::from_slice(&body)
            .with_context(|| format!("{} did not return JSON", self.provider.label()))?;
        let found = results(self.provider, &reply)?;
        Ok(self.render(&found))
    }

    fn render(&self, found: &[Found]) -> String {
        let mut text = format!("{} results for {:?}", self.provider.label(), self.query);
        if found.is_empty() {
            text.push_str("\nNo results.");
        }
        for (number, result) in found.iter().take(self.results.into()).enumerate() {
            let _ = write!(text, "\n\n{}. {}\n{}", number + 1, result.title, result.url);
            if !result.snippet.is_empty() {
                let _ = write!(text, "\n{}", result.snippet);
            }
        }
        text
    }
}

/// The results in a service's reply, in its order.
fn results(provider: SearchProvider, reply: &Value) -> Result<Vec<Found>> {
    let (list, snippet) = match provider {
        SearchProvider::Brave => (&reply["web"]["results"], "description"),
        SearchProvider::Tavily | SearchProvider::Searxng => (&reply["results"], "content"),
    };
    let list = match list {
        Value::Array(list) => list.as_slice(),
        // Brave leaves out the web section when nothing matches.
        Value::Null if provider == SearchProvider::Brave && reply.is_object() => &[],
        _ => bail!("{} returned results in an unknown shape", provider.label()),
    };
    Ok(list
        .iter()
        .filter_map(|item| {
            let url = item["url"].as_str()?;
            Url::parse(url)
                .ok()
                .filter(|url| matches!(url.scheme(), "http" | "https"))?;
            Some(Found {
                title: plain(item["title"].as_str().unwrap_or(url), 200),
                url: plain(url, 2048),
                snippet: plain(
                    item[snippet].as_str().unwrap_or_default(),
                    MAX_SNIPPET_CHARS,
                ),
            })
        })
        .collect())
}

/// Text without markup, entities, control characters or extra spaces, cut at `limit` characters.
fn plain(text: &str, limit: usize) -> String {
    let mut stripped = String::with_capacity(text.len());
    let mut in_tag = false;
    for character in text.chars() {
        match character {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if in_tag => {}
            character if character.is_control() => stripped.push(' '),
            character => stripped.push(character),
        }
    }
    let decoded = stripped
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&");
    let words: Vec<_> = decoded.split_whitespace().collect();
    let joined = words.join(" ");
    match joined.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", &joined[..end]),
        None => joined,
    }
}

#[async_trait]
impl Action for SearchAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn approval_subject(&self) -> Option<ApprovalSubject> {
        let origin = self.endpoint.origin().ascii_serialization();
        Some(ApprovalSubject {
            fingerprint: format!("web_search {origin}"),
            summary: format!("Searches with {}", self.provider.label()),
        })
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let limit = Duration::from_secs(self.settings.timeout_seconds.into());
        let result = tokio::select! {
            _ = cancel.cancelled() => return ActionResult::Rejected("web search stopped".into()),
            result = tokio::time::timeout(limit, self.search()) => result,
        };
        match result {
            Ok(Ok(content)) => ActionResult::Completed {
                content,
                source: self.endpoint.origin().ascii_serialization(),
                images: Vec::new(),
            },
            Ok(Err(error)) => ActionResult::Rejected(format!("{error:#}")),
            Err(_) => ActionResult::Rejected("web search timed out".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_service_reply_gives_titles_links_and_snippets() -> Result<()> {
        let brave = json!({"web":{"results":[
            {"title":"Release <strong>notes</strong>","url":"https://example.com/notes",
             "description":"What&#39;s new &amp; fixed"},
            {"title":"No link"},
            {"title":"Script","url":"javascript:alert(1)","description":"skip"},
        ]}});
        let found = results(SearchProvider::Brave, &brave)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].title, "Release notes");
        assert_eq!(found[0].snippet, "What's new & fixed");
        let tavily = json!({"query":"q","results":[
            {"title":"Guide","url":"https://example.org/guide","content":"Step\none","score":0.9},
        ]});
        let found = results(SearchProvider::Tavily, &tavily)?;
        assert_eq!(found[0].snippet, "Step one");
        let searxng = json!({"results":[{"url":"https://example.net/","content":""}]});
        let found = results(SearchProvider::Searxng, &searxng)?;
        assert_eq!(found[0].title, "https://example.net/");
        assert!(results(SearchProvider::Brave, &json!({"query":{}}))?.is_empty());
        assert!(results(SearchProvider::Tavily, &json!({"error":"bad key"})).is_err());
        assert!(results(SearchProvider::Searxng, &json!([])).is_err());
        Ok(())
    }

    #[test]
    fn long_snippets_are_cut_on_a_character_boundary() {
        let long = "é".repeat(MAX_SNIPPET_CHARS + 50);
        let cut = plain(&long, MAX_SNIPPET_CHARS);
        assert_eq!(cut.chars().count(), MAX_SNIPPET_CHARS + 1);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn a_query_must_be_one_bounded_line() {
        let settings = Arc::new(WebSearch {
            provider: Some(SearchProvider::Searxng),
            endpoint: Some("https://search.example/search".into()),
            ..WebSearch::default()
        });
        let prepare = |arguments| prepare(arguments, settings.clone());
        let action = prepare(json!({"query":"  rust 2024 edition  "})).unwrap();
        assert_eq!(action.plan().target, "SearXNG search: rust 2024 edition");
        assert_eq!(action.plan().effect, Effect::PublicFetch);
        for arguments in [
            json!({"query":"   "}),
            json!({"query":"one\ntwo"}),
            json!({"query":"x".repeat(MAX_QUERY_CHARS + 1)}),
            json!({"query":"x","results":0}),
            json!({"query":"x","results":11}),
            json!({"query":"x","engine":"other"}),
        ] {
            assert!(prepare(arguments.clone()).is_err(), "{arguments}");
        }
    }
}
