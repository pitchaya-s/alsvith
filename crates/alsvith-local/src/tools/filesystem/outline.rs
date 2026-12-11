mod grammar;

use std::{
    collections::BinaryHeap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use alsvith_core::{Action, ActionContext, ActionResult, Effect, Plan, ToolSpec};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use tree_sitter_tags::TagsContext;

use crate::{
    tools::unsafe_display_character,
    workspace::{Workspace, normal_path},
};

use super::{append, arguments, path_target, search::PathFilter};

pub(in crate::tools) const OUTLINE_TOOL: &str = "code_outline";
const DEFAULT_LIMIT: usize = 60;
const MAX_DEFINITIONS: usize = 160;
const MAX_FILES: usize = 1024;
const MAX_PARSE_BYTES: usize = 16 * 1024 * 1024;
const MAX_NAME_BYTES: usize = 160;

pub(in crate::tools) fn specification() -> ToolSpec {
    ToolSpec {
        name: OUTLINE_TOOL.into(),
        description: "Find code definitions and their source lines in Rust, Python, Go, JavaScript, and TypeScript files. Omit query for an outline or supply part of a definition name to find it across the workspace. Uses local syntax parsing.".into(),
        needs_operator: false,
        schema: json!({
            "type": "object",
            "properties": {
                "directory": {"type": "string", "description": "workspace-relative folder, omit for workspace root"},
                "glob": {"type": "string", "description": "only matching paths, such as src/**/*.rs or src/lib.rs"},
                "query": {"type": "string", "description": "case-insensitive definition name or part of one", "minLength": 1, "maxLength": MAX_NAME_BYTES},
                "limit": {"type": "integer", "minimum": 1, "maximum": MAX_DEFINITIONS, "default": DEFAULT_LIMIT},
            },
            "additionalProperties": false,
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    directory: PathBuf,
    glob: Option<String>,
    query: Option<String>,
    limit: Option<usize>,
}

struct Outline {
    workspace: Workspace,
    plan: Plan,
    directory: PathBuf,
    filter: PathFilter,
    query: Option<String>,
    limit: usize,
}

pub(super) fn prepare(input: Value, workspace: Workspace) -> Result<Box<dyn Action>> {
    let Request {
        directory,
        glob,
        query,
        limit,
    } = arguments(input)?;
    let directory = normal_path(&directory).context("directory must be workspace-relative")?;
    if !directory.as_os_str().is_empty() {
        workspace.validate_path(&directory)?;
    }
    let filter = PathFilter::new(glob.as_deref())?;
    let query = query.as_deref().map(str::trim);
    ensure!(
        query.is_none_or(|query| !query.is_empty()
            && query.len() <= MAX_NAME_BYTES
            && !query.chars().any(unsafe_display_character)),
        "query must contain a definition name or fragment of at most {MAX_NAME_BYTES} bytes"
    );
    let limit = limit.unwrap_or(DEFAULT_LIMIT);
    ensure!(
        (1..=MAX_DEFINITIONS).contains(&limit),
        "limit must be from 1 to {MAX_DEFINITIONS}"
    );
    let mut preview = match query {
        Some(query) => format!("Find code definitions matching {query:?}"),
        None => "Outline code definitions".into(),
    };
    if let Some(glob) = glob {
        preview.push_str(&format!(" in files matching {glob:?}"));
    }
    Ok(Box::new(Outline {
        plan: Plan {
            effect: Effect::WorkspaceRead,
            target: path_target(&directory),
            preview,
        },
        workspace,
        directory,
        filter,
        query: query.map(str::to_lowercase),
        limit,
    }))
}

#[async_trait]
impl Action for Outline {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let cancelled = Arc::new(AtomicUsize::new(0));
        let worker_cancelled = cancelled.clone();
        let worker_token = cancel.clone();
        let source = self.plan.target.clone();
        let worker =
            tokio::task::spawn_blocking(move || self.run(&worker_token, &worker_cancelled));
        let result = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                cancelled.store(1, Ordering::Relaxed);
                return ActionResult::Rejected("code outline cancelled".into());
            }
            result = worker => result,
        };
        match result {
            Ok(Ok(content)) => ActionResult::Completed {
                content,
                source,
                images: Vec::new(),
            },
            Ok(Err(error)) => ActionResult::Rejected(error.to_string()),
            Err(_) => ActionResult::Rejected("code outline worker stopped".into()),
        }
    }
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct Definition {
    rank: usize,
    file: usize,
    line: usize,
    name: String,
    kind: &'static str,
}

impl Outline {
    fn run(&self, cancel: &CancellationToken, cancelled: &AtomicUsize) -> Result<String> {
        let (paths, scan_limited) = self.workspace.scan(&self.directory, cancel)?;
        let mut parser = TagsContext::new();
        let mut results = BinaryHeap::with_capacity(self.limit + 1);
        let mut total = 0;
        let mut files = 0;
        let mut parse_bytes = 0;
        let mut parse_limited = false;
        let mut unreadable = 0;
        for (file, path) in paths
            .iter()
            .enumerate()
            .filter(|(_, path)| self.filter.selects(path))
        {
            ensure!(!cancel.is_cancelled(), "code outline cancelled");
            let Some(grammar) = grammar::for_path(path) else {
                continue;
            };
            if files == MAX_FILES {
                parse_limited = true;
                break;
            }
            files += 1;
            let Ok(source) = self.workspace.read(path) else {
                unreadable += 1;
                continue;
            };
            parse_bytes += source.len();
            if parse_bytes > MAX_PARSE_BYTES {
                parse_limited = true;
                break;
            }
            let config = grammar.as_ref().context("load definition patterns")?;
            let (tags, _) = parser.generate_tags(config, source.as_bytes(), Some(cancelled))?;
            let mut in_file = 0;
            for tag in tags {
                let tag = tag?;
                if !tag.is_definition {
                    continue;
                }
                let Some(name) = source.get(tag.name_range) else {
                    continue;
                };
                if name.is_empty()
                    || name.len() > MAX_NAME_BYTES
                    || name.chars().any(unsafe_display_character)
                {
                    continue;
                }
                let Some(rank) = self.rank(name, in_file) else {
                    continue;
                };
                in_file += 1;
                total += 1;
                results.push(Definition {
                    rank,
                    file,
                    line: tag.span.start.row + 1,
                    name: name.into(),
                    kind: config.syntax_type_name(tag.syntax_type_id),
                });
                if results.len() > self.limit {
                    results.pop();
                }
            }
        }
        let mut output = String::new();
        for definition in results.into_sorted_vec() {
            let line = format!(
                "{}:{}: {} {}\n",
                paths[definition.file].display(),
                definition.line,
                definition.kind,
                definition.name
            );
            if !append(&mut output, &line) {
                return Ok(output);
            }
        }
        if output.is_empty() {
            output.push_str("No matching definitions in the scanned files\n");
        }
        let mut notes = String::new();
        if total > self.limit {
            notes.push_str("[definition limit reached. Narrow the query or directory]\n");
        }
        if scan_limited {
            notes.push_str("[directory scan limit reached. Narrow the directory]\n");
        }
        if parse_limited {
            notes.push_str("[source parsing limit reached. Narrow the directory or glob]\n");
        }
        if unreadable > 0 {
            notes.push_str(&format!("[{unreadable} source files could not be read]\n"));
        }
        append(&mut output, &notes);
        Ok(output)
    }

    fn rank(&self, name: &str, in_file: usize) -> Option<usize> {
        let Some(query) = &self.query else {
            // Show a few definitions from each file before going deeper into one file.
            return Some(in_file);
        };
        let name = name.to_lowercase();
        if &name == query {
            Some(0)
        } else if name.starts_with(query) {
            Some(1)
        } else if name.contains(query) {
            Some(2)
        } else {
            None
        }
    }
}
