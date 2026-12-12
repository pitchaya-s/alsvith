use std::path::Path;

use alsvith_core::{Effect, Planning, Rule, Tools};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;

use crate::{
    config::{Policy, ToolFilter, ToolPermission, ToolRuleDecision, ToolRules},
    mcp::{RemoteServer, valid_tool_name},
};

use super::{
    DELEGATE_TOOL, Toolbox,
    process::{
        self,
        background::{OUTPUT_TOOL, START_TOOL, STOP_TOOL},
    },
    web,
};

#[derive(Serialize)]
pub struct CallAccess {
    pub permission: Rule,
    pub catalog_permission: Rule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path_permission: Option<Rule>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<ToolRuleDecision>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<ToolBlock>,
}

#[derive(Serialize)]
pub struct FileAccess {
    pub read: Rule,
    pub edit: Rule,
    pub replace: Rule,
    pub patch: Rule,
    pub automatic_read: bool,
    pub attachment: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub argument_policy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolBlock {
    Model,
    ToolList,
    Session,
    Policy,
    Workspace,
    WorkspaceSharing,
    Planning,
    Filesystem,
    Sandbox,
    WorkspacePathPolicy,
    Connection,
    CatalogChanged,
    Admission,
    Unconfigured,
    BackgroundOff,
    NoLanguageServer,
    McpCatalogSmall,
}

impl ToolBlock {
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Model => "tool calling is disabled for this connection",
            Self::ToolList => "excluded by the profile's tool list",
            Self::Session => "disabled in session",
            Self::Policy => "denied by the active policy",
            Self::Workspace => "select a workspace folder",
            Self::WorkspaceSharing => "enable workspace sharing for this provider",
            Self::Planning => "unavailable during planning",
            Self::Filesystem => "file edits are unavailable for this workspace filesystem",
            Self::Sandbox => "the process sandbox is unavailable",
            Self::WorkspacePathPolicy => "stdio MCP runs outside workspace path permissions",
            Self::Connection => "the MCP connection is closed",
            Self::CatalogChanged => "the MCP tool catalog changed",
            Self::Admission => "outside this request's admitted tool selection",
            Self::Unconfigured => "set web_search.provider to choose a search service",
            Self::NoLanguageServer => "add a server under language_servers to look up code",
            Self::McpCatalogSmall => {
                "the available MCP tool contracts fit within the eager loading limit"
            }
            Self::BackgroundOff => {
                "set execution.process.background.max_processes to start background processes"
            }
        }
    }
}

impl Toolbox {
    pub(crate) fn delegation_permission(&self) -> Rule {
        if self.disabled_in_session(DELEGATE_TOOL) {
            return Rule::Deny;
        }
        Rule::Ask.intersect(self.policy().tool_rules.catalog_rule(DELEGATE_TOOL))
    }

    pub(crate) fn evaluate_call(
        &self,
        name: &str,
        arguments: &Value,
        catalog: Rule,
        mut observe: impl FnMut(ToolRuleDecision),
    ) -> (Rule, Option<Rule>) {
        let path = self.path_permission(name, arguments);
        let tool_rules = &self.policy.tool_rules;
        let url = (name == "web_fetch" && tool_rules.conditional(name))
            .then(|| arguments.get("url").and_then(Value::as_str))
            .flatten()
            .and_then(|url| web::public_url(url).ok());
        let host = url.as_ref().and_then(web::normalized_host);
        let permission = tool_rules.evaluate(name, arguments, host).fold(
            catalog.intersect(path.unwrap_or(Rule::Allow)),
            |limit, decision| {
                observe(decision);
                limit.intersect(decision.decision)
            },
        );
        (permission, path)
    }

    fn path_permission(&self, name: &str, arguments: &Value) -> Option<Rule> {
        let path = arguments.get("path").and_then(Value::as_str).map(Path::new);
        if let Some(folder) = arguments.get(super::folders::FOLDER_ARGUMENT) {
            // A call that names no added folder fails while it is prepared.
            let folder = self
                .folders()
                .iter()
                .find(|candidate| Some(candidate.name.as_str()) == folder.as_str())?;
            return match name {
                "files_read" => path.map(|path| folder.workspace.path_read(path)),
                _ => None,
            };
        }
        let workspace = self.workspace()?;
        match name {
            "files_read" => path.map(|path| workspace.path_read(path)),
            "files_edit" | "files_replace" => path.map(|path| workspace.path_edit(path)),
            "files_patch" => super::filesystem::patch_permission(workspace, arguments),
            "git_inspect" => Some(workspace.git_read(Path::new(".git/HEAD"))),
            _ => None,
        }
    }

    pub(crate) fn file_access(&self, path: &Path) -> Result<FileAccess> {
        let workspace = self.workspace().context("select a workspace folder")?;
        let blocked = workspace
            .validate_path(path)
            .err()
            .map(|error| error.to_string());
        let allowed = blocked.is_none();
        let read = workspace.path_read(path);
        let edit = workspace.path_edit(path);
        let decision = |tool, scope: Rule| {
            if allowed {
                self.rule(tool).intersect(scope)
            } else {
                Rule::Deny
            }
        };
        Ok(FileAccess {
            read: decision("files_read", read),
            edit: decision("files_edit", edit),
            replace: decision("files_replace", edit),
            patch: decision("files_patch", edit),
            automatic_read: allowed
                && self.share_workspace
                && self.policy.workspace_read == Rule::Allow
                && read == Rule::Allow,
            attachment: allowed && self.policy.workspace_read != Rule::Deny && read != Rule::Deny,
            argument_policy: ["files_read", "files_edit", "files_replace", "files_patch"]
                .into_iter()
                .any(|name| self.policy.tool_rules.conditional(name)),
            blocked,
        })
    }

    pub(crate) fn mcp_access(
        &self,
        server: &RemoteServer,
        name: &str,
    ) -> std::result::Result<Rule, ToolBlock> {
        if server.is_stdio() && !self.stdio_allowed(&self.policy) {
            return Err(ToolBlock::WorkspacePathPolicy);
        }
        if !server.is_open() {
            return Err(ToolBlock::Connection);
        }
        if !server.tool_current(name) {
            return Err(ToolBlock::CatalogChanged);
        }
        if !self.admits_mcp_tool(server, name) {
            return Err(ToolBlock::Admission);
        }
        let approval = server
            .remote_name(name)
            .map(|tool| self.policy.mcp_rule(server.id(), tool));
        self.access(name, Effect::Integration, approval)
    }

    pub(super) fn access(
        &self,
        name: &str,
        effect: Effect,
        approval: Option<Rule>,
    ) -> std::result::Result<Rule, ToolBlock> {
        if effect != Effect::Integration && !self.admits_local_tool(name) {
            return Err(ToolBlock::Admission);
        }
        self.configured_access(name, effect, approval, &self.policy, self.planning)
    }

    pub(super) fn configured_access(
        &self,
        name: &str,
        effect: Effect,
        approval: Option<Rule>,
        policy: &Policy,
        planning: Option<Planning>,
    ) -> std::result::Result<Rule, ToolBlock> {
        if !self.enabled {
            return Err(ToolBlock::Model);
        }
        if name == super::search::SEARCH_TOOL && self.search.is_none() {
            return Err(ToolBlock::Unconfigured);
        }
        if name == super::code::CODE_TOOL && self.language_servers.is_none() {
            return Err(ToolBlock::NoLanguageServer);
        }
        if !tool_selected(self.exposed.as_ref(), name) {
            return Err(ToolBlock::ToolList);
        }
        if planning.is_some_and(|planning| !planning.allows(effect)) {
            return Err(ToolBlock::Planning);
        }
        if matches!(name, START_TOOL | OUTPUT_TOOL | STOP_TOOL) {
            if self.process_settings.background.max_processes == 0 {
                return Err(ToolBlock::BackgroundOff);
            }
            // Following processes is offered only where they can be started.
            if name != START_TOOL
                && (!self.process_available || policy.rule(Effect::Process) == Rule::Deny)
            {
                return Err(ToolBlock::Sandbox);
            }
        }
        let effect_ceiling = policy.rule(effect);
        let permission = approval
            .unwrap_or(effect_ceiling)
            .intersect(policy.tool_rules.catalog_rule(name));
        if effect_ceiling == Rule::Deny || permission == Rule::Deny {
            return Err(ToolBlock::Policy);
        }
        if matches!(
            effect,
            Effect::WorkspaceRead | Effect::WorkspaceEdit | Effect::Process
        ) {
            let workspace = self.workspace.as_ref().ok_or(ToolBlock::Workspace)?;
            if !self.share_workspace {
                return Err(ToolBlock::WorkspaceSharing);
            }
            if effect == Effect::WorkspaceEdit && !workspace.edit_supported() {
                return Err(ToolBlock::Filesystem);
            }
        }
        if effect == Effect::Process && !self.process_available {
            return Err(ToolBlock::Sandbox);
        }
        if self.disabled_in_session(name) {
            return Err(ToolBlock::Session);
        }
        Ok(permission)
    }
}

pub(crate) fn validate_tool_rules(tool_rules: &ToolRules) -> Result<()> {
    for layer in tool_rules.layers() {
        for (name, permission) in layer {
            ensure!(
                valid_tool_name(name),
                "invalid tool name {name:?} in tool_rules"
            );
            let ToolPermission::Arguments { rules, .. } = permission else {
                continue;
            };
            for (index, rule) in rules.iter().enumerate() {
                let index = index + 1;
                ensure!(
                    !rule.arguments.is_empty()
                        || rule.argv_prefix.is_some()
                        || rule.url_host.is_some(),
                    "tool_rules for {name:?} rule {index} requires a match condition. Use default for unmatched calls"
                );
                for pointer in rule.arguments.keys() {
                    ensure!(
                        valid_pointer(pointer),
                        "invalid JSON pointer {pointer:?} in tool_rules for {name:?} rule {index}"
                    );
                }
                if let Some(prefix) = &rule.argv_prefix {
                    ensure!(
                        name == "process_run" || name == START_TOOL,
                        "argv_prefix is available for process_run and process_start"
                    );
                    ensure!(
                        prefix
                            .first()
                            .is_some_and(|program| process::valid_executable(program))
                            && prefix.len() <= process::MAX_ARGUMENTS
                            && prefix
                                .iter()
                                .all(|argument| process::valid_argument(argument)),
                        "tool_rules for {name} rule {index} needs a valid executable and argument prefix"
                    );
                }
                if let Some(host) = &rule.url_host {
                    ensure!(name == "web_fetch", "url_host is available for web_fetch");
                    let url = web::public_url(&format!("https://{host}/"));
                    ensure!(
                        !host.contains('*')
                            && url.as_ref().ok().and_then(web::normalized_host)
                                == Some(host.as_str()),
                        "tool_rules for web_fetch rule {index} needs a canonical public host"
                    );
                }
            }
        }
    }
    Ok(())
}

fn valid_pointer(pointer: &str) -> bool {
    (pointer.is_empty() || pointer.starts_with('/'))
        && !pointer.chars().any(char::is_control)
        && pointer
            .split('~')
            .skip(1)
            .all(|escape| escape.starts_with(['0', '1']))
}

pub(crate) fn tool_selected(selection: Option<&ToolFilter>, name: &str) -> bool {
    selection.is_none_or(|filter| {
        if name.starts_with("mcp__") {
            filter.selects(name)
        } else {
            filter.selects_alias(name, Some(&name.replacen('_', ".", 1)))
        }
    })
}
