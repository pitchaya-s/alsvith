//! `code_lookup`: questions about code for the configured language servers.

use std::path::Path;

use alsvith_core::{Action, ActionContext, ActionResult, Effect, Plan, ToolSpec};
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::{Value, json};

use crate::{
    lsp::{LanguageServers, Lookup, Operation},
    workspace::Workspace,
};

pub(crate) const CODE_TOOL: &str = "code_lookup";

/// The contract, naming the file types the configured servers read.
pub(super) fn specification(extensions: &[String]) -> ToolSpec {
    let served = if extensions.is_empty() {
        String::new()
    } else {
        let listed: Vec<String> = extensions
            .iter()
            .map(|extension| format!(".{extension}"))
            .collect();
        format!(" It reads {} files.", listed.join(", "))
    };
    ToolSpec {
        name: CODE_TOOL.into(),
        description: format!(
            "Ask a language server about code in a workspace file: where a name is defined or implemented, where it is used (references), its type and documentation (hover), the file's symbols, project symbols matching a query, or the file's errors and warnings (diagnostics). Name the line and the symbol on it to ask about a place. Lines count from 1.{served}"
        ),
        needs_operator: false,
        schema: json!({
            "type": "object",
            "properties": {
                "operation": {"type": "string", "enum": Operation::NAMES},
                "path": {
                    "type": "string",
                    "description": "workspace-relative file. For workspace_symbols, any file in the language to search",
                },
                "line": {
                    "type": "integer", "minimum": 1,
                    "description": "for definition, implementation, references and hover",
                },
                "symbol": {"type": "string", "description": "the name on that line to ask about"},
                "column": {
                    "type": "integer", "minimum": 1,
                    "description": "where on the line, when symbol is not given",
                },
                "query": {"type": "string", "description": "the name to search for with workspace_symbols"},
            },
            "required": ["operation", "path"],
            "additionalProperties": false,
        }),
    }
}

struct LookupAction {
    plan: Plan,
    lookup: Lookup,
    servers: LanguageServers,
    workspace: Workspace,
}

pub(super) fn prepare(
    arguments: Value,
    servers: LanguageServers,
    workspace: Option<Workspace>,
) -> Result<Box<dyn Action>> {
    let workspace = workspace.context("this tool needs a workspace")?;
    let lookup: Lookup = serde_json::from_value(arguments)
        .map_err(|_| anyhow::anyhow!("arguments did not match the registered schema"))?;
    lookup.validate()?;
    workspace.validate_path(Path::new(&lookup.path))?;
    let (name, _) = servers.serving(&lookup.path)?;
    let at = match (lookup.line, &lookup.symbol) {
        (Some(line), Some(symbol)) => format!(" {symbol} on line {line} of"),
        (Some(line), None) => format!(" line {line} of"),
        _ => String::new(),
    };
    let preview = match &lookup.query {
        Some(query) if lookup.operation == Operation::WorkspaceSymbols => {
            format!("Ask the {name} language server for symbols matching {query:?}")
        }
        _ => format!(
            "Ask the {name} language server to {} for{at} {}",
            lookup.operation.describe(),
            lookup.path
        ),
    };
    Ok(Box::new(LookupAction {
        plan: Plan {
            effect: Effect::WorkspaceRead,
            target: lookup.path.clone(),
            preview,
        },
        lookup,
        servers,
        workspace,
    }))
}

#[async_trait]
impl Action for LookupAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let result = tokio::select! {
            _ = cancel.cancelled() => {
                return ActionResult::Rejected("the lookup was cancelled".into());
            }
            result = self.servers.lookup(&self.workspace, &self.lookup) => result,
        };
        match result {
            Ok(content) => ActionResult::Completed {
                content,
                source: "language server".into(),
                images: Vec::new(),
            },
            Err(error) => ActionResult::Rejected(format!("{error:#}")),
        }
    }
}
