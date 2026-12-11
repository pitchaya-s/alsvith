use alsvith_core::{Effect, TOOL_SEARCH, ToolSpec, question::QUESTION_TOOL};
use serde_json::json;

use super::{
    code::CODE_TOOL,
    filesystem::{
        MAX_CONTEXT_LINES, MAX_PATCH_BYTES, MAX_PATCH_STRIP, OUTLINE_TOOL, outline_specification,
    },
    process::background::{self, OUTPUT_TOOL, START_TOOL, STOP_TOOL},
    search::SEARCH_TOOL,
    todo::TODO_TOOL,
};

pub(super) const BUILTIN_TOOLS: [(&str, Effect); 18] = [
    ("files_read", Effect::WorkspaceRead),
    ("files_list", Effect::WorkspaceRead),
    ("files_search", Effect::WorkspaceRead),
    ("files_edit", Effect::WorkspaceEdit),
    ("files_replace", Effect::WorkspaceEdit),
    ("files_patch", Effect::WorkspaceEdit),
    ("git_inspect", Effect::WorkspaceRead),
    (OUTLINE_TOOL, Effect::WorkspaceRead),
    (CODE_TOOL, Effect::WorkspaceRead),
    ("process_run", Effect::Process),
    (START_TOOL, Effect::Process),
    (OUTPUT_TOOL, Effect::LocalCompute),
    (STOP_TOOL, Effect::LocalCompute),
    ("web_fetch", Effect::PublicFetch),
    (SEARCH_TOOL, Effect::PublicFetch),
    (TOOL_SEARCH, Effect::LocalCompute),
    (QUESTION_TOOL, Effect::OperatorInput),
    (TODO_TOOL, Effect::LocalCompute),
];

pub(super) fn effect(name: &str) -> Option<Effect> {
    BUILTIN_TOOLS
        .into_iter()
        .find_map(|(tool, effect)| (tool == name).then_some(effect))
}

/// The contract for commands that run in the workspace folder itself.
pub(super) fn workspace_process(network: bool) -> ToolSpec {
    let network = if network { "available" } else { "unavailable" };
    ToolSpec {
        name: "process_run".into(),
        description: format!(
            "Ask to run a program in the workspace folder. Files it changes stay changed. Use argv, not shell syntax. Run sh -c for pipelines. Network is {network}."
        ),
        needs_operator: false,
        schema: json!({
            "type":"object",
            "properties":{
                "argv":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":40},
                "cwd":{"type":"string","description":"workspace-relative folder to run in"},
            },
            "required":["argv"],
            "additionalProperties":false,
        }),
    }
}

/// The contract for commands that keep running, built from the one for commands that finish.
pub(super) fn process_start(run: ToolSpec) -> ToolSpec {
    ToolSpec {
        name: START_TOOL.into(),
        description: format!(
            "Ask to start a program that keeps running in the background, such as a development server or a file watcher, where process_run would run it. Returns its number and first output. Read more with process_output and end it with process_stop. {}",
            run.description
                .split_once(". ")
                .map_or("", |(_, rest)| rest)
        ),
        ..run
    }
}

pub(super) fn specification(name: &str) -> ToolSpec {
    if name == OUTPUT_TOOL || name == STOP_TOOL {
        return background::specification(name);
    }
    if name == START_TOOL {
        return process_start(specification("process_run"));
    }
    if name == QUESTION_TOOL {
        return super::question::specification();
    }
    if name == TODO_TOOL {
        return super::todo::specification();
    }
    if name == SEARCH_TOOL {
        return super::search::specification();
    }
    if name == TOOL_SEARCH {
        return super::mcp_search::specification();
    }
    if name == CODE_TOOL {
        return super::code::specification(&[]);
    }
    if name == OUTLINE_TOOL {
        return outline_specification();
    }
    let path = json!({"type":"string","description":"workspace-relative path"});
    let (description, properties, required) = match name {
        "files_read" => (
            "Read a bounded UTF-8 excerpt with source line numbers, or a whole PNG, JPEG, GIF or WebP picture or PDF document",
            json!({
                "path":path,"start_line":{"type":"integer","minimum":1},"lines":{"type":"integer","minimum":1,"maximum":300}
            }),
            vec!["path"],
        ),
        "files_list" => (
            "List accessible regular files below a workspace directory",
            json!({
                "directory":{"type":"string","description":"omit for workspace root"},
                "glob":{"type":"string","description":"only matching paths, such as src/**/*.rs. Without / it matches file names anywhere"}
            }),
            vec![],
        ),
        "files_search" => (
            "Find literal text or a regular expression in accessible UTF-8 files",
            json!({
                "query":{"type":"string"},
                "directory":{"type":"string","description":"omit for workspace root"},
                "regex":{"type":"boolean","description":"query is a regular expression without backreferences or lookaround"},
                "ignore_case":{"type":"boolean"},
                "glob":{"type":"string","description":"only matching paths, such as **/*.rs"},
                "context":{"type":"integer","minimum":0,"maximum":MAX_CONTEXT_LINES,"description":"lines shown around each match"}
            }),
            vec!["query"],
        ),
        "files_edit" => (
            "Propose creating or replacing one UTF-8 file. The user reviews the exact diff.",
            json!({
                "path":path, "text":{"type":"string","description":"complete desired file content"}
            }),
            vec!["path", "text"],
        ),
        "files_replace" => (
            "Propose replacing one exact, uniquely matching snippet in an existing UTF-8 file. Include enough surrounding context for a unique match.",
            json!({"path":path, "old":{"type":"string","minLength":1}, "new":{"type":"string"}}),
            vec!["path", "old", "new"],
        ),
        "files_patch" => (
            "Propose one unified text patch for one or more workspace files. Use Git-style --- and +++ headers, @@ ranges and exact context. Supports creating, removing, renaming and editing files, including regular-file executable mode changes. All affected paths share one review.",
            json!({
                "patch":{"type":"string","minLength":1,"maxLength":MAX_PATCH_BYTES},
                "strip":{"type":"integer","minimum":0,"maximum":MAX_PATCH_STRIP,"description":"leading path components to remove. Defaults to stripping standard Git a/ and b/ prefixes"}
            }),
            vec!["patch"],
        ),
        "git_inspect" => (
            "Read the current Git HEAD reference and resolve a loose ref when present",
            json!({}),
            vec![],
        ),
        "process_run" => (
            "Ask to run a system executable inside an isolated copy of selected workspace files. Use argv, not shell syntax.",
            json!({
                "argv":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":40},
                "scratch":{"type":"boolean","description":"make the disposable workspace copy writable"},
            }),
            vec!["argv"],
        ),
        "web_fetch" => (
            "Ask to fetch one public HTTPS URL. No script execution or redirects.",
            json!({
                "url":{"type":"string"}
            }),
            vec!["url"],
        ),
        _ => unreachable!("only registered tools have specifications"),
    };
    ToolSpec {
        name: name.into(),
        description: description.into(),
        needs_operator: false,
        schema: json!({"type":"object","properties":properties,"required":required,"additionalProperties":false}),
    }
}
