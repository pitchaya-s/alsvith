mod access;
mod admission;
mod catalog;
mod checks;
mod code;
mod filesystem;
mod folders;
mod lua;
mod mcp_search;
pub(crate) mod process;
mod question;
mod search;
mod todo;
mod web;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

use alsvith_core::{
    Action, ApprovalOffer, Call, Effect, FinishObjection, Planning, PreparedTool, Rule,
    TOOL_SEARCH, ToolConcurrency, ToolSpec, Tools, question::QUESTION_TOOL,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    config::{ConfigScope, Policy, ToolFilter},
    mcp::RemoteServer,
    store::edits::EditRecorder,
    workspace::{Workspace, folders::Folder},
};

use catalog::{BUILTIN_TOOLS, effect, specification};

pub use crate::workspace::configure_workspace as load_workspace;
pub use access::{CallAccess, FileAccess, ToolBlock};
pub(crate) use access::{tool_selected, validate_tool_rules};
pub use admission::{AdmittedMcpTools, AdmittedTools};
pub use lua::LuaTool;
pub use process::sandbox_available;
pub(crate) use process::workspace_supported;
pub use todo::{TodoItem, TodoList, TodoStatus};

pub(crate) const DELEGATE_TOOL: &str = "agents_delegate";

pub fn known_tool(name: &str) -> bool {
    let normalized = name.replace('.', "_");
    normalized == DELEGATE_TOOL || effect(&normalized).is_some()
}

pub(crate) fn lua_tool_id(name: &str) -> Option<&str> {
    name.strip_prefix("lua_")
        .or_else(|| name.strip_prefix("lua."))
}

#[derive(Serialize)]
pub struct ToolInfo {
    #[serde(flatten)]
    pub specification: ToolSpec,
    pub permission: Rule,
    pub effect: Effect,
    pub review_required: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub path_policy: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub argument_policy: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub blocked: Option<ToolBlock>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Arc<Value>>,
}

impl ToolInfo {
    pub fn selection_label(&self) -> &'static str {
        if let Some(blocked) = self.blocked {
            blocked.explanation()
        } else if self.argument_policy {
            "argument rules apply"
        } else if self.review_required {
            "review required"
        } else if self.path_policy {
            "workspace path rules apply"
        } else if self.specification.needs_operator {
            "operator response required"
        } else {
            "allowed"
        }
    }
}

#[derive(Clone)]
pub struct Toolbox {
    workspace: Option<Workspace>,
    policy: Policy,
    exposed: Option<ToolFilter>,
    disabled: BTreeSet<String>,
    process_available: bool,
    process_settings: Arc<crate::config::ProcessSettings>,
    checks: checks::SessionChecks,
    enabled: bool,
    share_workspace: bool,
    config_scope: Option<ConfigScope>,
    remote: Vec<RemoteServer>,
    mcp_search_threshold: usize,
    prompt_commands: Arc<[crate::mcp::PromptCommand]>,
    resource_mentions: Arc<[crate::mcp::ResourceMention]>,
    lua_tools: BTreeMap<String, LuaTool>,
    planning: Option<Planning>,
    admission: Option<Arc<AdmittedTools>>,
    edit_recorder: Option<EditRecorder>,
    search: Option<Arc<crate::config::WebSearch>>,
    folder_guides: Option<filesystem::FolderGuides>,
    /// Commands the model started that keep running, shared by every copy of this toolbox.
    background: process::background::Processes,
    /// The language servers `code_lookup` asks, when any is configured.
    language_servers: Option<crate::lsp::LanguageServers>,
    /// Folders outside the workspace that the read tools can read by name.
    folders: Arc<[Folder]>,
}

impl Toolbox {
    pub fn new(
        mut workspace: Option<Workspace>,
        policy: Policy,
        exposed: Option<ToolFilter>,
        enabled: bool,
        share_workspace: bool,
        process_available: bool,
    ) -> Result<Self> {
        if let Some(workspace) = workspace.as_mut() {
            workspace.set_permissions(&policy.workspace_paths)?;
        }
        Ok(Self {
            workspace,
            policy,
            exposed,
            disabled: BTreeSet::new(),
            process_available,
            process_settings: Default::default(),
            checks: Default::default(),
            enabled,
            share_workspace,
            config_scope: None,
            remote: Vec::new(),
            mcp_search_threshold: usize::MAX,
            prompt_commands: Arc::from([]),
            resource_mentions: Arc::from([]),
            lua_tools: BTreeMap::new(),
            planning: None,
            admission: None,
            edit_recorder: None,
            search: None,
            folder_guides: None,
            background: Default::default(),
            language_servers: None,
            folders: Arc::from([]),
        })
    }

    /// Offer `web_search` through this service when it names one.
    pub fn with_web_search(mut self, settings: &crate::config::WebSearch) -> Self {
        self.search = settings
            .provider
            .is_some()
            .then(|| Arc::new(settings.clone()));
        self
    }

    pub(crate) fn with_mcp_tool_search(mut self, context_window: usize) -> Self {
        self.mcp_search_threshold = context_window.saturating_mul(3) / 10;
        self
    }

    /// Send each subfolder's guide with the model's first read below it, when the agent takes
    /// workspace guidance.
    pub fn with_folder_guides(
        mut self,
        settings: &crate::config::WorkspaceConfig,
        agent_takes_guidance: bool,
    ) -> Self {
        self.folder_guides = (agent_takes_guidance
            && settings.discover_instructions
            && settings.folder_guides)
            .then(|| filesystem::FolderGuides::new(&settings.guide_names, settings.guide_max_bytes))
            .flatten();
        self
    }

    /// Let the read tools read these folders by name, under the workspace's path rules. Commands
    /// can read them too.
    pub(crate) fn with_folders(mut self, folders: Vec<Folder>) -> Result<Self> {
        self.folders = folders.into();
        self.apply_path_rules()?;
        Ok(self)
    }

    /// The folders outside the workspace that the read tools can read.
    pub(crate) fn folders(&self) -> &[Folder] {
        &self.folders
    }

    fn apply_path_rules(&mut self) -> Result<()> {
        if let Some(workspace) = self.workspace.as_mut() {
            workspace.set_permissions(&self.policy.workspace_paths)?;
        }
        if !self.folders.is_empty() {
            let mut folders = self.folders.to_vec();
            for folder in &mut folders {
                folder
                    .workspace
                    .set_permissions(&self.policy.workspace_paths)?;
            }
            self.folders = folders.into();
        }
        Ok(())
    }

    pub fn with_config_scope(mut self, scope: ConfigScope) -> Self {
        self.config_scope = Some(scope);
        self
    }

    /// Use these machine settings for commands. The policy still decides where they run.
    pub fn with_process_settings(mut self, settings: &crate::config::ProcessSettings) -> Self {
        self.process_settings = Arc::new(settings.clone());
        self
    }

    /// Answer `code_lookup` with these language servers. Call after `with_process_settings`,
    /// whose folders and variables contained servers use.
    pub fn with_language_servers(
        mut self,
        servers: &BTreeMap<String, crate::config::LanguageServer>,
    ) -> Self {
        let servers = crate::lsp::LanguageServers::new(servers, self.process_settings.clone());
        self.language_servers = (!servers.is_empty()).then_some(servers);
        self
    }

    /// Run these commands after tool calls and before a turn ends.
    pub fn with_checks(mut self, checks: crate::config::Checks) -> Self {
        self.checks = checks::SessionChecks::new(checks);
        self
    }

    /// Start a turn that has changed nothing yet. Copies made earlier keep their own record.
    pub(crate) fn begin_turn(&mut self) {
        self.checks = self.checks.for_turn();
    }

    /// Count work done outside this toolbox, such as a delegated task, as a change to check.
    pub(crate) fn mark_changed(&self) {
        self.checks.mark_changed();
    }

    fn check_runner(&self) -> checks::Runner {
        checks::Runner {
            workspace: self.workspace.clone(),
            scope: self.process_scope(),
            available: self.process_available,
        }
    }

    /// Run the commands configured before each turn and return what they add to the prompt.
    /// Turns without a workspace run none. An error refuses the turn.
    pub(crate) async fn turn_context(
        &self,
        prompt: &str,
        cancel: CancellationToken,
    ) -> Result<String> {
        if self.workspace.is_none() {
            return Ok(String::new());
        }
        self.checks
            .turn_context(self.check_runner(), prompt, cancel)
            .await
    }

    /// Follow `action` with the commands configured for its tool. Planning turns and turns
    /// without a workspace run none.
    fn attend(&self, call: &Call, action: Box<dyn Action>) -> PreparedTool {
        PreparedTool::Action(if self.planning.is_some() || self.workspace.is_none() {
            action
        } else {
            self.checks
                .attend(&call.name, &call.arguments, action, || self.check_runner())
        })
    }

    fn process_scope(&self) -> process::ProcessScope {
        let mut settings = self.process_settings.clone();
        if !self.folders.is_empty() {
            Arc::make_mut(&mut settings).read.extend(
                self.folders
                    .iter()
                    .map(|folder| folder.workspace.root().display().to_string()),
            );
        }
        process::ProcessScope {
            mode: self.policy.command_mode(),
            network: self.policy.command_network(),
            settings,
        }
    }

    pub(crate) fn set_edit_recorder(&mut self, recorder: Option<EditRecorder>) {
        self.edit_recorder = recorder;
    }

    pub(crate) fn with_lua_tools(mut self, tools: &BTreeMap<String, LuaTool>) -> Self {
        self.lua_tools = tools
            .iter()
            .map(|(name, tool)| (format!("lua_{name}"), tool.clone()))
            .collect();
        self
    }

    pub(crate) fn lua_revisions(&self) -> BTreeMap<&str, &str> {
        self.lua_tools
            .iter()
            .filter(|(name, _)| self.access(name, Effect::LocalCompute, None).is_ok())
            .map(|(name, tool)| (name.as_str(), tool.digest()))
            .collect()
    }

    pub(crate) fn for_planning(&self, planning: Planning) -> Self {
        let mut tools = self.clone();
        tools.planning = Some(planning);
        tools
    }

    pub(crate) fn restrict_to_code_review(&mut self) {
        self.policy.restrict_to_code_review();
        self.language_servers = None;
        self.checks = Default::default();
        self.set_remote(Vec::new());
    }

    pub(crate) fn set_remote(&mut self, remote: Vec<RemoteServer>) {
        self.prompt_commands = remote
            .iter()
            .flat_map(RemoteServer::prompt_commands)
            .collect();
        self.resource_mentions = remote
            .iter()
            .flat_map(RemoteServer::resource_mentions)
            .collect();
        self.remote = remote;
    }

    /// The resources of the connected MCP servers, as `@` mentions.
    pub(crate) fn resource_mentions(&self) -> &[crate::mcp::ResourceMention] {
        &self.resource_mentions
    }

    /// The prompts of the connected MCP servers, as slash commands.
    pub(crate) fn prompt_commands(&self) -> &[crate::mcp::PromptCommand] {
        &self.prompt_commands
    }

    pub(crate) fn remote(&self) -> &[RemoteServer] {
        &self.remote
    }

    pub(crate) fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The commands the model started that keep running.
    pub(crate) fn background(&self) -> &process::background::Processes {
        &self.background
    }

    pub(crate) fn workspace(&self) -> Option<&Workspace> {
        self.workspace.as_ref()
    }

    pub(crate) fn use_worktree(&mut self, path: &Path) -> Result<String> {
        let workspace = self
            .workspace
            .as_ref()
            .context("select a Git workspace for editable delegation")?
            .in_worktree(path)?;
        let identity = workspace.identity()?;
        self.workspace = Some(workspace);
        Ok(identity)
    }

    pub(crate) fn restrict_approvals(&mut self, admitted: &Policy) -> Result<()> {
        self.policy = self.policy.restricted_by(admitted);
        self.apply_path_rules()
    }

    pub(crate) fn stdio_allowed(&self, policy: &Policy) -> bool {
        self.workspace.is_none() || !policy.workspace_paths.restrictive()
    }

    pub(crate) fn set_disabled_tools(&mut self, disabled: &BTreeSet<String>) {
        self.disabled.clone_from(disabled);
    }

    pub(crate) fn disabled_in_session(&self, tool: &str) -> bool {
        self.disabled.contains(tool)
    }

    pub fn tool_catalog(&self, include_disabled: bool) -> Vec<ToolInfo> {
        let remote: Vec<_> = self.remote.iter().map(RemoteServer::latest).collect();
        self.catalog(include_disabled, &remote)
    }

    fn catalog(&self, include_disabled: bool, remote: &[RemoteServer]) -> Vec<ToolInfo> {
        let search_needed = mcp_search::reaches_threshold(
            self.admitted_mcp_specs(remote),
            self.mcp_search_threshold,
        );
        let builtins = BUILTIN_TOOLS.into_iter().filter_map(|(name, effect)| {
            let access = self.access(name, effect, None).and_then(|rule| {
                if name == TOOL_SEARCH && !search_needed {
                    Err(ToolBlock::McpCatalogSmall)
                } else {
                    Ok(rule)
                }
            });
            (include_disabled || access.is_ok()).then(|| ToolInfo {
                specification: match self.policy.command_mode() {
                    crate::config::ProcessMode::Workspace if name == "process_run" => {
                        catalog::workspace_process(self.policy.command_network())
                    }
                    crate::config::ProcessMode::Workspace
                        if name == process::background::START_TOOL =>
                    {
                        catalog::process_start(catalog::workspace_process(
                            self.policy.command_network(),
                        ))
                    }
                    _ if name == code::CODE_TOOL => code::specification(
                        &self
                            .language_servers
                            .as_ref()
                            .map(crate::lsp::LanguageServers::extensions)
                            .unwrap_or_default(),
                    ),
                    _ => folders::add_argument(specification(name), &self.folders),
                },
                permission: access.unwrap_or(Rule::Deny),
                effect,
                review_required: access.is_ok_and(Rule::requires_review),
                path_policy: self.policy.workspace_paths.restrictive()
                    && matches!(
                        effect,
                        Effect::WorkspaceRead | Effect::WorkspaceEdit | Effect::Process
                    ),
                blocked: access.err(),
                argument_policy: self.policy.tool_rules.conditional(name),
                output_schema: None,
            })
        });
        let remote = remote.iter().flat_map(|server| {
            server
                .specifications()
                .into_iter()
                .filter_map(move |specification| {
                    let effect = Effect::Integration;
                    let access = self.mcp_access(server, &specification.name);
                    (include_disabled || access.is_ok()).then(|| ToolInfo {
                        output_schema: server.output_schema(&specification.name),
                        argument_policy: self.policy.tool_rules.conditional(&specification.name),
                        specification,
                        permission: access.unwrap_or(Rule::Deny),
                        effect,
                        review_required: access.is_ok_and(Rule::requires_review),
                        path_policy: false,
                        blocked: access.err(),
                    })
                })
        });
        let scripted = self.lua_tools.iter().filter_map(|(name, tool)| {
            let effect = Effect::LocalCompute;
            let access = self.access(name, effect, None);
            (include_disabled || access.is_ok()).then(|| ToolInfo {
                specification: tool.specification(name),
                permission: access.unwrap_or(Rule::Deny),
                effect,
                review_required: access.is_ok_and(Rule::requires_review),
                path_policy: false,
                argument_policy: self.policy.tool_rules.conditional(name),
                blocked: access.err(),
                output_schema: tool.output_schema(),
            })
        });
        builtins.chain(remote).chain(scripted).collect()
    }

    fn admitted_mcp_specs<'a>(
        &'a self,
        remote: &'a [RemoteServer],
    ) -> impl Iterator<Item = &'a ToolSpec> {
        remote.iter().flat_map(|server| {
            server
                .tool_specs()
                .filter(|tool| self.mcp_access(server, &tool.name).is_ok())
        })
    }
}

#[async_trait]
impl Tools for Toolbox {
    fn approval_offer(&self, action: &dyn Action) -> Option<ApprovalOffer> {
        let max_seconds = self
            .policy
            .remember_approvals
            .seconds(action.plan().effect)?;
        let subject = action.approval_subject()?;
        let mut digest = Sha256::new();
        serde_json::to_writer(
            &mut digest,
            &(self.policy.execution_rules(), subject.fingerprint),
        )
        .ok()?;
        Some(ApprovalOffer {
            fingerprint: format!("{:x}", digest.finalize()),
            summary: subject.summary,
            max_seconds,
        })
    }

    fn specifications(&self) -> Vec<ToolSpec> {
        self.catalog(false, &self.remote)
            .into_iter()
            .map(|tool| tool.specification)
            .collect()
    }

    fn can_defer(&self, tool_name: &str) -> bool {
        crate::mcp::scoped_parts(tool_name).is_some()
    }

    fn rule(&self, tool_name: &str) -> Rule {
        if tool_name == TOOL_SEARCH
            && self.access(tool_name, Effect::LocalCompute, None).is_ok()
            && !mcp_search::reaches_threshold(
                self.admitted_mcp_specs(&self.remote),
                self.mcp_search_threshold,
            )
        {
            return Rule::Deny;
        }
        let decision = match self.remote.iter().find(|server| server.contains(tool_name)) {
            Some(server) => self.mcp_access(server, tool_name).ok(),
            None => effect(tool_name)
                .or_else(|| {
                    self.lua_tools
                        .contains_key(tool_name)
                        .then_some(Effect::LocalCompute)
                })
                .and_then(|effect| self.access(tool_name, effect, None).ok()),
        };
        decision.unwrap_or(Rule::Deny)
    }

    fn rule_for_call(&self, call: &Call) -> Rule {
        let catalog = self.rule(&call.name);
        if catalog == Rule::Deny {
            return catalog;
        }
        self.evaluate_call(&call.name, &call.arguments, catalog, |_| {})
            .0
    }

    fn concurrency(&self, tool_name: &str) -> ToolConcurrency {
        if effect(tool_name) == Some(Effect::WorkspaceRead) {
            ToolConcurrency::WorkspaceReads
        } else {
            ToolConcurrency::Sequential
        }
    }

    async fn validate_scope(&self) -> Result<()> {
        let config = self.config_scope.clone();
        let workspace = self.workspace.clone();
        let folders = self.folders.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(config) = config.as_ref() {
                config.validate()?;
            }
            if let Some(workspace) = workspace.as_ref() {
                workspace.validate_scope()?;
            }
            for folder in folders.iter() {
                folder
                    .workspace
                    .validate_scope()
                    .with_context(|| format!("the added folder {} changed", folder.name))?;
            }
            Ok(())
        })
        .await
        .context("scope validation worker stopped")?
    }

    async fn prepare(&self, call: &Call) -> Result<PreparedTool> {
        ensure!(
            self.rule_for_call(call) != Rule::Deny,
            "tool is not available in this session"
        );
        if call.name == QUESTION_TOOL {
            return Ok(PreparedTool::Question(arguments(call.arguments.clone())?));
        }
        if call.name == process::background::OUTPUT_TOOL
            || call.name == process::background::STOP_TOOL
        {
            let action = process::background::prepare(
                &call.name,
                call.arguments.clone(),
                self.background.clone(),
            )?;
            return Ok(self.attend(call, action));
        }
        if call.name == code::CODE_TOOL {
            let servers = self
                .language_servers
                .clone()
                .context("no language server is configured")?;
            let action = code::prepare(call.arguments.clone(), servers, self.workspace.clone())?;
            return Ok(self.attend(call, action));
        }
        if call.name == search::SEARCH_TOOL {
            let settings = self
                .search
                .clone()
                .context("web search is not configured")?;
            let action = search::prepare(call.arguments.clone(), settings)?;
            return Ok(self.attend(call, action));
        }
        if call.name == TOOL_SEARCH {
            let action = mcp_search::prepare(
                call.arguments.clone(),
                self.admitted_mcp_specs(&self.remote),
            )?;
            return Ok(self.attend(call, action));
        }
        if let Some(tool) = self.lua_tools.get(&call.name) {
            let tool = tool.clone();
            let owned = call.clone();
            return tokio::task::spawn_blocking(move || tool.prepare(&owned))
                .await
                .context("Lua tool planner stopped")?
                .map(|action| self.attend(call, action));
        }
        for remote in &self.remote {
            if let Some(action) = remote.prepare(call)? {
                return Ok(self.attend(call, action));
            }
        }
        let project_workspace = self.policy.workspace_read == Rule::Allow;
        if call.name == process::background::START_TOOL {
            let workspace = self
                .workspace
                .clone()
                .context("this tool needs a workspace")?;
            let request = arguments(call.arguments.clone())?;
            let process = self.process_scope();
            let background = self.background.clone();
            return tokio::task::spawn_blocking(move || {
                process::prepare_start(&workspace, request, project_workspace, &process, background)
            })
            .await
            .context("tool planner stopped")?
            .map(|action| self.attend(call, action));
        }
        if let Some((owned, folder)) = folders::split(call, &self.folders)? {
            let folder = folder.clone();
            let workspace = folder.workspace.clone();
            let files = filesystem::FileTools {
                edit_recorder: None,
                scope: None,
                guides: None,
                language_servers: None,
            };
            return tokio::task::spawn_blocking(move || {
                filesystem::prepare(owned, workspace, files).map(|action| {
                    Box::new(folders::InFolder::new(action, folder)) as Box<dyn Action>
                })
            })
            .await
            .context("tool planner stopped")?
            .map(|action| self.attend(call, action));
        }
        let owned = call.clone();
        let workspace = self.workspace.clone();
        let process = self.process_scope();
        let files = filesystem::FileTools {
            edit_recorder: self.edit_recorder.clone(),
            scope: self.config_scope.clone(),
            guides: self.folder_guides.clone(),
            language_servers: self.language_servers.clone(),
        };
        tokio::task::spawn_blocking(move || {
            prepare(owned, workspace, project_workspace, process, files)
        })
        .await
        .context("tool planner stopped")?
        .map(|action| self.attend(call, action))
    }

    async fn finish_check(&self, cancel: CancellationToken) -> Result<Option<FinishObjection>> {
        if self.planning.is_some() || self.workspace.is_none() {
            return Ok(None);
        }
        self.checks.review(self.check_runner(), cancel).await
    }

    fn finish_attempts(&self) -> u32 {
        self.checks.attempts()
    }
}

fn prepare(
    call: Call,
    workspace: Option<Workspace>,
    project_workspace: bool,
    process: process::ProcessScope,
    files: filesystem::FileTools,
) -> Result<Box<dyn Action>> {
    if call.name == "web_fetch" {
        return web::prepare(call.arguments);
    }
    if call.name == todo::TODO_TOOL {
        return todo::prepare(call.arguments);
    }
    let workspace = workspace.context("this tool needs a workspace")?;
    if call.name == "process_run" {
        return Ok(Box::new(process::ProcessAction::prepare(
            &workspace,
            arguments(call.arguments)?,
            project_workspace,
            &process,
        )?));
    }
    filesystem::prepare(call, workspace, files)
}

fn arguments<T: serde::de::DeserializeOwned>(value: Value) -> Result<T> {
    serde_json::from_value(value)
        .map_err(|_| anyhow::anyhow!("arguments did not match the registered schema"))
}

pub(crate) fn unsafe_display_character(character: char) -> bool {
    character.is_control() || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
