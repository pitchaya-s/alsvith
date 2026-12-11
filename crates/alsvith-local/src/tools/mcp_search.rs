use alsvith_core::{
    Action, ActionContext, ActionResult, Effect, Plan, TOOL_SEARCH, ToolSearchMatch, ToolSpec,
};
use anyhow::{Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

const MAX_QUERY_CHARS: usize = 160;
const MAX_RESULTS: usize = 5;
const MAX_DESCRIPTION_BYTES: usize = 320;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Search {
    query: String,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    MAX_RESULTS
}

pub(super) fn specification() -> ToolSpec {
    ToolSpec {
        name: TOOL_SEARCH.into(),
        description: "Find available MCP tools by exact name or keywords in their names and descriptions. Search before calling a tool whose contract is absent. Matching contracts can become available on the next step. Use an exact tool name or a short query for the most relevant results.".into(),
        schema: json!({
            "type":"object",
            "properties": {
                "query":{"type":"string","minLength":1,"maxLength":MAX_QUERY_CHARS},
                "limit":{"type":"integer","minimum":1,"maximum":MAX_RESULTS},
            },
            "required":["query"],
            "additionalProperties":false,
        }),
        needs_operator: false,
    }
}

pub(super) fn reaches_threshold<'a>(
    tools: impl Iterator<Item = &'a ToolSpec>,
    threshold: usize,
) -> bool {
    if threshold == usize::MAX {
        return false;
    }
    let mut bytes = 0_usize;
    for tool in tools {
        if let Ok(encoded) = serde_json::to_vec(tool) {
            bytes = bytes.saturating_add(encoded.len() + 1);
            if bytes >= threshold {
                return true;
            }
        }
    }
    false
}

pub(super) fn prepare<'a>(
    arguments: Value,
    tools: impl Iterator<Item = &'a ToolSpec>,
) -> Result<Box<dyn Action>> {
    let request: Search = super::arguments(arguments)?;
    let query = request.query.trim();
    ensure!(
        !query.is_empty()
            && query.chars().count() <= MAX_QUERY_CHARS
            && !query.chars().any(super::unsafe_display_character),
        "enter a tool search query of up to {MAX_QUERY_CHARS} characters on one line"
    );
    ensure!(
        (1..=MAX_RESULTS).contains(&request.limit),
        "tool search returns up to {MAX_RESULTS} matches"
    );
    let normalized = query.to_lowercase();
    let mut terms: Vec<_> = normalized
        .split(|character: char| !character.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .collect();
    terms.sort_unstable();
    terms.dedup();
    ensure!(!terms.is_empty(), "enter a tool name or keywords");

    let mut matches: Vec<_> = tools
        .filter_map(|tool| {
            let name = tool.name.to_lowercase();
            let description = tool.description.to_lowercase();
            let mut score = if normalized == name { 1000 } else { 0 };
            for term in &terms {
                if name.contains(term) {
                    score += 8;
                } else if description.contains(term) {
                    score += 1;
                }
            }
            (score > 0).then_some((score, tool))
        })
        .collect();
    matches.sort_unstable_by(|(left_score, left), (right_score, right)| {
        right_score
            .cmp(left_score)
            .then_with(|| left.name.cmp(&right.name))
    });
    let matches: Vec<_> = matches
        .into_iter()
        .take(request.limit)
        .map(|(_, tool)| ToolSearchMatch {
            name: tool.name.clone(),
            description: tool.description
                [..tool.description.floor_char_boundary(MAX_DESCRIPTION_BYTES)]
                .into(),
        })
        .collect();
    Ok(Box::new(SearchAction {
        content: serde_json::to_string(&matches)?,
        plan: Plan {
            effect: Effect::LocalCompute,
            target: format!("Search MCP tools for {query:?}"),
            preview: "Read matching descriptions from the admitted tool catalog.".into(),
        },
    }))
}

struct SearchAction {
    content: String,
    plan: Plan,
}

#[async_trait]
impl Action for SearchAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, _: ActionContext) -> ActionResult {
        ActionResult::Completed {
            content: self.content,
            source: "MCP tool catalog".into(),
            images: Vec::new(),
        }
    }
}
