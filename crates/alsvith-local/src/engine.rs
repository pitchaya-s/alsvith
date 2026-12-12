mod compaction;
mod context;
mod delegation;
mod diagnostics;
mod goals;
mod mcp;
mod memory;
mod options;
mod preset;
mod schedules;
mod session_transfer;
mod turn;
mod workflows;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    path::PathBuf,
    sync::Arc,
};

use crate::session::DelegationOrigin;
pub use crate::session::TurnInput as Invocation;
pub use crate::tools::process::background::ProcessSummary;
use alsvith_core::{Effect, ReasoningEffort, Rule, Tools};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::{
        Agent, Command, LoadedConfig, Plugin, Profile, ProfileExtensions, PromptFile,
        SessionExtensions, Workflow, discover_prompt_files, prompt_roots,
        skills::{Discovery, Overrides as SkillOverrides},
    },
    mcp::{ServerConfig, ServerSelection},
    provider::HttpModel,
    store::{SessionHistory, SessionPreset, SessionTarget, Store},
    tools::{
        CallAccess, DELEGATE_TOOL, FileAccess, ToolBlock, ToolInfo, Toolbox, load_workspace,
        sandbox_available, workspace_supported,
    },
    workspace::{SourceMatches, Workspace, WorktreeSession},
};

use self::context::ContextPlan;
pub use self::diagnostics::ConnectionNotice;
use self::mcp::McpPool;
pub use self::mcp::{McpInfo, McpState};
pub use self::options::WorkspaceSelection;
pub use self::turn::{RunSignals, SubmissionResult};

#[derive(Clone)]
pub struct Options {
    pub profile: Option<String>,
    pub agent: Option<String>,
    pub policy: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub effort: Option<ReasoningEffort>,
    pub discovered_context_window: Option<usize>,
    pub workspace: WorkspaceSelection,
    /// Absolute folders beside the workspace that the read tools can also read.
    pub folders: Vec<PathBuf>,
    pub share_workspace: Option<bool>,
    pub trust_project: bool,
    pub tool_selection: ToolSelection,
    pub skill_overrides: SkillOverrides,
    pub session_extensions: SessionExtensions,
}

#[derive(Clone, Default)]
pub struct ToolSelection {
    pub disabled_tools: BTreeSet<String>,
    pub mcp: BTreeMap<String, ServerSelection>,
}

pub struct PreparedCommand {
    pub invocation: Invocation,
    pub warnings: Vec<String>,
}

impl From<Invocation> for PreparedCommand {
    fn from(invocation: Invocation) -> Self {
        Self {
            invocation,
            warnings: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct Engine {
    pub config: Arc<LoadedConfig>,
    pub store: Store,
    pub profile: String,
    pub policy_id: Option<String>,
    pub provider_id: String,
    pub workspace: Option<String>,
    pub model: Arc<HttpModel>,
    pub effort: ReasoningEffort,
    pub workspace_shared: bool,
    pub process_available: bool,
    pub connection_notices: Vec<ConnectionNotice>,
    mcp_catalog: Option<Vec<McpInfo>>,
    mcp_pool: Option<Arc<McpPool>>,
    /// Markdown prompt files found when the session opened.
    prompt_files: Arc<Vec<PromptFile>>,
    context: ContextPlan,
    settings: Profile,
    preset: SessionPreset,
    agent: Agent,
    extensions: ProfileExtensions,
    toolbox: Toolbox,
    scope: String,
    delegation: Option<DelegationOrigin>,
    _delegated_checkout: Option<Arc<WorktreeSession>>,
    _delegation_launch: Option<Arc<File>>,
    context_window: usize,
}

impl Engine {
    /// The folders beside the workspace that the read tools can read, by name.
    pub fn added_folders(&self) -> impl Iterator<Item = (&str, &std::path::Path)> {
        self.toolbox
            .folders()
            .iter()
            .map(|folder| (folder.name.as_str(), folder.workspace.root()))
    }

    pub fn file_access(&self, path: &std::path::Path) -> Result<FileAccess> {
        self.toolbox.file_access(path)
    }

    pub fn check_tool_call(&self, name: &str, arguments: &Value) -> Result<CallAccess> {
        ensure!(
            arguments.is_object(),
            "tool arguments must be a JSON object"
        );
        let tool = self
            .tool_catalog(true)
            .into_iter()
            .find(|tool| tool.specification.name == name)
            .with_context(|| format!("unknown tool {name:?} in the current catalog"))?;
        let mut rules = Vec::new();
        let (permission, path_permission) =
            self.toolbox
                .evaluate_call(name, arguments, tool.permission, |rule| rules.push(rule));
        Ok(CallAccess {
            permission,
            path_permission,
            catalog_permission: tool.permission,
            rules,
            blocked: tool.blocked,
        })
    }

    /// The commands the model left running in this conversation, and those that ended lately.
    pub fn background_processes(&self) -> Vec<ProcessSummary> {
        self.toolbox.background().summaries()
    }

    /// How many commands the model left running are still running.
    pub fn running_background_processes(&self) -> usize {
        self.toolbox.background().running()
    }

    /// Stop a command the model left running, and report its last output.
    pub async fn stop_background_process(&self, number: u32) -> Result<String> {
        self.toolbox.background().stop(number).await
    }

    pub fn tool_catalog(&self, include_disabled: bool) -> Vec<ToolInfo> {
        let mut tools = self.toolbox.tool_catalog(include_disabled);
        let permission = self.toolbox.delegation_permission();
        if let Some(policy) = self
            .delegation_policy()
            .filter(|_| include_disabled || permission != Rule::Deny)
        {
            let blocked = (permission == Rule::Deny).then(|| {
                if self.toolbox.disabled_in_session(DELEGATE_TOOL) {
                    ToolBlock::Session
                } else {
                    ToolBlock::Policy
                }
            });
            tools.push(ToolInfo {
                specification: delegation::specification(self, policy),
                permission,
                effect: Effect::AgentDelegation,
                review_required: permission.requires_review(),
                path_policy: false,
                argument_policy: self.toolbox.policy().tool_rules.conditional(DELEGATE_TOOL),
                blocked,
                output_schema: None,
            });
        }
        tools
    }

    pub fn same_scope(&self, other: &Self) -> bool {
        self.scope == other.scope
    }

    pub async fn browse_session(&self, id: Uuid) -> Result<SessionHistory> {
        self.store
            .session_history(id, self.scope.clone(), self.workspace.clone())
            .await
    }

    pub async fn browse_session_state(&self, id: Uuid) -> Result<crate::store::SessionState> {
        self.store
            .session_state(id, self.scope.clone(), self.workspace.clone())
            .await
    }

    pub async fn load(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
    ) -> Result<Self> {
        let mut engine = Self::build(config, store, options, ephemeral, None).await?;
        engine.refresh_mcp(false).await;
        Ok(engine)
    }

    pub async fn load_for_supervisor(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
    ) -> Result<Self> {
        Ok(Self::build(config, store, options, ephemeral, None)
            .await?
            .with_mcp_pool())
    }

    fn with_mcp_pool(mut self) -> Self {
        if !self.extensions.mcp.is_empty() {
            self.mcp_pool = Some(Arc::new(McpPool::new(self.extensions.mcp.keys())));
        }
        self
    }

    pub async fn load_preset(&self, options: &Options) -> Result<Self> {
        ensure!(
            options.provider.as_deref() == Some(self.provider_id.as_str())
                && options.model.as_deref() == Some(self.model.model_name()),
            "preset changes the selected model connection"
        );
        self.rebuild_in_scope(self.config.clone(), options).await
    }

    pub async fn rebuild_in_scope(
        &self,
        config: Arc<LoadedConfig>,
        options: &Options,
    ) -> Result<Self> {
        config.scope.validate()?;
        let mut engine = Self::build(config, self.store.clone(), options, None, Some(self)).await?;
        ensure!(
            self.same_scope(&engine),
            "preset changes the workspace scope"
        );
        engine.refresh_mcp(false).await;
        Ok(engine)
    }

    async fn build(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        previous: Option<&Self>,
    ) -> Result<Self> {
        let (name, settings) = config.profile(options.profile.as_deref())?;
        let (settings, agent) = config
            .settings
            .resolve_agent(settings, options.agent.as_deref())?;
        let (policy_id, policy) = config.policy(&settings, options.policy.as_deref())?;
        let mut extensions = config.settings.extensions(&settings)?;
        extensions.apply_session(&options.session_extensions)?;
        options.skill_overrides.validate(&extensions.skills)?;
        let (provider_id, mut provider) = config.provider_with_override(
            &settings,
            options.provider.as_deref(),
            options.model.as_deref(),
        )?;
        let effort = config.effort(&agent, options.effort);
        provider.validate_effort(effort)?;
        if let Some(window) = options.discovered_context_window {
            provider.context_window = Some(window.min(2_000_000));
        }
        let fallbacks = config.fallbacks(&provider)?;
        // Any connection may answer the next request, so the history must fit the smallest.
        let context_window = fallbacks
            .iter()
            .map(|(_, fallback)| fallback.window())
            .fold(provider.window(), usize::min);
        agent.budgets.validate(context_window)?;
        let reusable = previous.filter(|engine| {
            Arc::ptr_eq(&engine.config, &config)
                && engine.provider_id == provider_id
                && engine.model.model_name() == provider.model
                && engine.context_window == context_window
        });
        let model = match reusable {
            Some(engine) => engine.model.clone(),
            None => {
                let cooldown = provider.fallback_cooldown();
                let fallbacks = fallbacks
                    .into_iter()
                    .map(|(id, fallback)| HttpModel::new(&id, fallback, None, store.directory()))
                    .collect::<Result<Vec<_>>>()?;
                Arc::new(
                    HttpModel::new(&provider_id, provider, ephemeral, store.directory())?
                        .with_fallbacks(fallbacks, cooldown),
                )
            }
        };
        if agent.budgets.cost_usd.is_some()
            && let Some(connection) = model.unpriced()
        {
            bail!("cost budget requires pricing for {connection}");
        }
        let workspace_path = options.workspace.resolve(&config.settings.workspace)?;
        let local_model = model.is_local();
        let share_workspace = workspace_path.is_some()
            && options
                .share_workspace
                .unwrap_or(!local_model && config.settings.workspace.share);
        let workspace_shared = local_model || share_workspace;
        let (workspace, project_instructions, suggestion) = match workspace_path.as_deref() {
            Some(path) => {
                let (workspace, instructions, suggestion) = load_workspace(
                    path,
                    &config.settings.workspace.exclude,
                    options.trust_project,
                )?;
                let workspace =
                    workspace.with_gitignore(config.settings.workspace.respect_gitignore);
                (Some(workspace), instructions, suggestion)
            }
            None => {
                ensure!(
                    !options.trust_project,
                    "project configuration requires a selected workspace"
                );
                (None, Vec::new(), None)
            }
        };
        let folders = match workspace.as_ref() {
            Some(workspace) => crate::workspace::folders::open(
                workspace,
                &config.settings.workspace.folders,
                &options.folders,
                &config.settings.workspace.exclude,
                config.settings.workspace.respect_gitignore,
                store.directory(),
            )?,
            None => {
                ensure!(
                    options.folders.is_empty(),
                    "added folders need a selected workspace"
                );
                Vec::new()
            }
        };
        let mut connection_notices = Vec::new();
        if let Some(suggestion) = suggestion.filter(|suggestion| *suggestion != name) {
            connection_notices.push(ConnectionNotice::ProjectProfile(suggestion));
        }
        let process_available = workspace
            .as_ref()
            .is_some_and(|workspace| workspace_supported(workspace.root()))
            && workspace_shared
            && model.has_tools()
            && policy.process != Rule::Deny
            && policy.tool_rules.catalog_rule("process_run") != Rule::Deny
            && sandbox_available().await;
        let display_workspace = workspace
            .as_ref()
            .map(|workspace| workspace.root().display().to_string());
        let workspace_id = workspace
            .as_ref()
            .map(|workspace| workspace.identity())
            .transpose()?;
        let mut toolbox = Toolbox::new(
            workspace.clone(),
            policy,
            settings.tools.clone(),
            model.has_tools(),
            workspace_shared,
            process_available,
        )?
        .with_folders(folders)?
        .with_config_scope(config.scope.clone())
        .with_process_settings(&config.settings.execution.process)
        .with_language_servers(&config.settings.language_servers)
        .with_web_search(&config.settings.web_search)
        .with_mcp_tool_search(context_window)
        .with_folder_guides(
            &config.settings.workspace,
            agent
                .context
                .sources
                .contains(&crate::config::ContextSource::Workspace),
        )
        .with_checks(config.settings.execution.checks.for_profile(&name))
        .with_lua_tools(&config.settings.custom_tools);
        let context = ContextPlan::load(
            config.as_ref(),
            &agent,
            toolbox
                .workspace()
                .filter(|_| workspace_shared && toolbox.policy().workspace_read == Rule::Allow),
            &project_instructions,
        )?;
        let scope = format!(
            "{}:share={workspace_shared}:workspace={}",
            model.scope(),
            workspace_id.as_deref().unwrap_or("")
        );
        if let Some(previous) = reusable.filter(|engine| engine.scope == scope) {
            toolbox.set_remote(previous.toolbox.remote().to_vec());
        }

        let target = SessionTarget {
            connection: provider_id.clone(),
            model: model.model_name().to_owned(),
            workspace: workspace
                .as_ref()
                .map(|workspace| workspace.root().to_owned()),
            share_workspace,
            discovered_context_window: options.discovered_context_window,
        };
        let mut engine = Self {
            config,
            store,
            preset: options.session_preset(name.clone(), target),
            profile: name,
            policy_id,
            provider_id,
            workspace: display_workspace,
            model,
            effort,
            context,
            settings,
            agent,
            extensions,
            toolbox,
            scope,
            delegation: None,
            _delegated_checkout: None,
            _delegation_launch: None,
            context_window,
            workspace_shared,
            process_available,
            connection_notices,
            mcp_catalog: None,
            mcp_pool: None,
            prompt_files: Arc::default(),
        };
        engine.set_disabled_tools(&options.tool_selection.disabled_tools);
        engine.prompt_files = Arc::new(engine.discover_prompt_files());
        Ok(engine)
    }

    /// The prompt files that run as commands, beside the configured ones.
    pub fn prompt_files(&self) -> &[PromptFile] {
        &self.prompt_files
    }

    /// Whether `/name` names a configured command or a prompt file.
    pub fn has_command(&self, name: &str) -> bool {
        self.config.settings.user_command(name).is_some()
            || self.prompt_files.iter().any(|file| file.name == name)
    }

    fn discover_prompt_files(&self) -> Vec<PromptFile> {
        let settings = &self.config.settings;
        let plugins = self
            .config
            .plugins
            .iter()
            .filter(|plugin| plugin.enabled)
            .filter_map(Plugin::commands_directory)
            .collect();
        let workspace = self
            .toolbox
            .workspace()
            .filter(|_| self.toolbox.policy().workspace_read != Rule::Deny);
        let roots = prompt_roots(
            &settings.prompt_files,
            &self.config.directory(),
            plugins,
            workspace,
        );
        // Enabled commands and terminal actions keep their names.
        let taken = settings
            .commands
            .iter()
            .filter(|(_, command)| command.enabled)
            .flat_map(|(name, command)| std::iter::once(name).chain(&command.aliases))
            .chain(
                settings
                    .ui
                    .actions
                    .iter()
                    .filter(|(_, action)| action.enabled)
                    .flat_map(|(name, action)| std::iter::once(name).chain(&action.aliases)),
            )
            .cloned()
            .collect();
        discover_prompt_files(&roots, &taken)
    }

    pub fn agent_name(&self) -> &str {
        &self.settings.agent
    }

    fn guidance_workspace(&self) -> Option<&Workspace> {
        self.toolbox.workspace().filter(|_| {
            self.workspace_shared && self.toolbox.policy().workspace_read == Rule::Allow
        })
    }

    pub fn command(&self, name: &str, argument: &str) -> Result<PreparedCommand> {
        let Some(command) = self.config.settings.user_command(name) else {
            let file = self
                .prompt_files
                .iter()
                .find(|file| file.name == name)
                .with_context(|| format!("unknown or disabled command {name:?}"))?;
            return Ok(Invocation {
                prompt: file.render(argument),
                ..Invocation::default()
            }
            .into());
        };
        match command {
            Command {
                skill: Some(skill), ..
            } => self.skill_invocation(skill, argument),
            Command {
                prompt: Some(prompt),
                ..
            } => {
                let prompt = if argument.trim().is_empty() {
                    prompt.clone()
                } else {
                    format!("{prompt}\n\n{argument}")
                };
                Ok(Invocation {
                    prompt,
                    ..Invocation::default()
                }
                .into())
            }
            Command {
                workflow: Some(id), ..
            } => {
                let workflow = self
                    .config
                    .settings
                    .workflows
                    .get(id)
                    .context("unknown workflow")?;
                let Workflow::Conversation(workflow) = workflow else {
                    bail!("start task graph {id:?} with alsvth workflows start");
                };
                let mut steps = workflow.steps.iter().map(|stage| stage.prompt.clone());
                let mut prompt = steps.next().context("workflow has no stages")?;
                if !argument.trim().is_empty() {
                    prompt.push_str("\n\n");
                    prompt.push_str(argument);
                }
                Ok(Invocation {
                    prompt,
                    subsequent: steps.collect(),
                    ..Invocation::default()
                }
                .into())
            }
            _ => bail!("command has no usable action"),
        }
    }

    pub fn skill_invocation(&self, selector: &str, argument: &str) -> Result<PreparedCommand> {
        let matched = self.skill_library().read(selector)?;
        let mut instructions = Vec::with_capacity(matched.documents.len());
        for document in &matched.documents {
            if let Some(issue) = &document.summary.issue {
                let warning = matched.warnings.join("\n");
                bail!(
                    "{}{}Cannot load skill {} · {issue}",
                    warning,
                    if warning.is_empty() { "" } else { "\n" },
                    document.summary.source.display()
                );
            }
            instructions.push(document.body.as_str());
        }
        let prompt = if argument.trim().is_empty() {
            let name = &matched.documents[0].summary.name;
            if selector.starts_with('@') {
                format!("Apply the skills in {selector} to this session.")
            } else if matched.documents.len() == 1 {
                format!("Apply the {name} skill to this session.")
            } else {
                format!("Apply the matching {name} skills to this session.")
            }
        } else {
            argument.into()
        };
        let invocation = Invocation {
            prompt,
            extra_instructions: instructions.join("\n\n"),
            workspace_skill_sources: self.toolbox.workspace().map_or_else(Vec::new, |workspace| {
                matched
                    .documents
                    .iter()
                    .filter_map(|document| {
                        document
                            .summary
                            .source
                            .strip_prefix(workspace.root())
                            .ok()
                            .map(PathBuf::from)
                    })
                    .collect()
            }),
            ..Invocation::default()
        };
        invocation.validate()?;
        Ok(PreparedCommand {
            invocation,
            warnings: matched.warnings,
        })
    }

    pub fn skill_library(&self) -> crate::config::skills::Library {
        self.config.skills(
            self.extensions.skills.clone(),
            self.toolbox.workspace().cloned(),
            self.toolbox.policy().workspace_read != Rule::Deny,
            self.preset.skill_overrides.clone(),
        )
    }

    pub fn set_skill_overrides(&mut self, overrides: &SkillOverrides) -> Result<()> {
        overrides.validate(&self.extensions.skills)?;
        self.preset.skill_overrides = overrides.snapshot();
        Ok(())
    }

    pub fn extensions(&self) -> &ProfileExtensions {
        &self.extensions
    }

    pub fn replace_skill_settings(&mut self, skills: Discovery) {
        self.extensions.skills = skills;
    }

    pub fn replace_mcp_settings(&mut self, servers: BTreeMap<String, ServerConfig>) {
        self.extensions.mcp = servers;
    }

    pub async fn workspace_sources(
        &self,
        query: String,
        cancel: CancellationToken,
    ) -> Result<SourceMatches> {
        let Some(workspace) = self.toolbox.workspace().cloned() else {
            return Ok(SourceMatches::default());
        };
        ensure!(
            self.toolbox.policy().workspace_read != Rule::Deny,
            "this profile disables workspace reads"
        );
        self.toolbox.validate_scope().await?;
        let limit = self.config.settings.workspace.source_scan_limit;
        tokio::task::spawn_blocking(move || workspace.find_sources(&query, limit, &cancel)).await?
    }

    pub async fn read_source(&self, path: PathBuf) -> Result<String> {
        let workspace = self
            .toolbox
            .workspace()
            .cloned()
            .context("there is no selected workspace")?;
        ensure!(
            self.toolbox.policy().workspace_read != Rule::Deny,
            "this profile disables workspace reads"
        );
        self.toolbox.validate_scope().await?;
        tokio::task::spawn_blocking(move || workspace.read_selected(&path)).await?
    }
}
