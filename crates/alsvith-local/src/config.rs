use std::{
    collections::{BTreeMap, HashSet},
    env, fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

use alsvith_core::ReasoningEffort;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

mod actions;
mod agent;
mod checks;
mod context;
mod defaults;
mod delegation;
mod diff;
mod display;
pub use display::{DisplayPreset, Displays, SummaryMode};
mod extensions;
pub mod hooks;
mod inheritance;
mod keymaps;
mod language_servers;
mod layout;
mod lua;
mod managed;
mod onboarding;
mod plugins;
mod policy;
pub mod presentation;
mod process;
mod profile;
mod prompt_files;
mod providers;
mod reasoning;
mod sampling;
pub mod schedule;
mod search;
pub mod skills;
mod tool_filter;
mod ui;
mod validation;
pub mod workflow;
mod workspace;

pub use actions::{
    ActionArgs, AgentScope, ConversationList, Direction, PickerDefaults, PickerPlacement,
    PickerSort, TaskChildren,
};
pub use agent::{Agent, MemoryPolicy};
pub use checks::{CheckCommand, CheckTrigger, Checks, FinishCheck, ToolCheck, TurnCheck};
pub use context::{ContextPolicy, ContextSource};
pub use delegation::{DelegationIsolation, DelegationPolicy};
pub use diff::SettingChange;
pub use extensions::{ExtensionEdit, ExtensionSection, ProfileExtensions, SessionExtensions};
pub use keymaps::{Edit, KeyBinding, Keys, PickerContext, Submap, SubmapMode};
pub use language_servers::{EditDiagnostics, LanguageServer};
pub use layout::{BUILTIN_LAYOUTS, GridLayout, PanelPlacement, Track};
pub(crate) use lua::read as read_lua;
pub use managed::{ManagedConnections, connections_path};
pub use onboarding::{OnboardingPrompt, OnboardingSettings};
pub use plugins::{PLUGIN_DIRECTORY, PLUGIN_FILE, Plugin, PluginSettings};
pub use policy::{
    ApprovalRetention, McpPolicy, PathRule, Policy, ToolInputRule, ToolPermission,
    ToolRuleDecision, ToolRules, WorkspacePaths,
};
pub(crate) use process::host_path;
pub use process::{BackgroundSettings, ProcessMode, ProcessSettings};
pub use profile::{
    AlertKind, Command, Execution, Notifications, PlanningSettings, Profile, UnfocusedAlert,
};
pub use prompt_files::{
    PromptFile, PromptFilePaths, PromptFileSettings, PromptOrigin, PromptRoot,
    discover as discover_prompt_files, roots as prompt_roots,
};
pub use providers::{
    MediaRefusal, ProviderConfig, ProviderKind, StructuredOutputMode, validate_provider,
};
pub use reasoning::ReasoningSummary;
pub use sampling::Sampling;
pub use search::{MAX_SEARCH_RESULTS, SearchProvider, WebSearch};
pub(crate) use tool_filter::list;
pub use tool_filter::{SelectionDefault, ToolFilter};
pub use ui::{
    ActionBinding, DiffSettings, Disclosure, PasteSettings, PromptAutoOpen, PromptPlacement,
    PromptSettings, STATUS_MODULES, ShellEscape, StatusCommand, Statusline, Theme, UI_ACTIONS, Ui,
};
pub use validation::validate_id;
pub use workflow::{Workflow, WorkflowPlan};
pub use workspace::{
    CheckpointLimits, EditHistory, ListScope, MAX_FOLDERS, WorkspaceConfig, WorkspaceRoot,
};

const MAX_CONFIG_BYTES: usize = 1024 * 1024;

pub(crate) fn enabled_by_default() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Defaults {
    pub profile: String,
    pub policy: Option<String>,
    pub effort: ReasoningEffort,
}

impl Default for Defaults {
    fn default() -> Self {
        Self {
            profile: "general".into(),
            policy: None,
            effort: ReasoningEffort::Default,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub defaults: Defaults,
    pub providers: BTreeMap<String, ProviderConfig>,
    pub mcp: BTreeMap<String, crate::mcp::ServerConfig>,
    pub language_servers: BTreeMap<String, LanguageServer>,
    pub custom_tools: BTreeMap<String, crate::tools::LuaTool>,
    pub agents: BTreeMap<String, Agent>,
    pub profiles: BTreeMap<String, Profile>,
    pub policies: BTreeMap<String, Policy>,
    pub commands: BTreeMap<String, Command>,
    pub workflows: BTreeMap<String, Workflow>,
    pub schedules: BTreeMap<String, schedule::Schedule>,
    pub notifications: Notifications,
    pub execution: Execution,
    pub ui: Ui,
    pub themes: BTreeMap<String, Theme>,
    pub workspace: WorkspaceConfig,
    pub skills: skills::Discovery,
    pub plugins: PluginSettings,
    pub prompt_files: PromptFileSettings,
    pub web_search: WebSearch,
}

/// Themes that need no `themes` entry: the terminal's own colors and no colors at all.
pub const BUILTIN_THEMES: &[&str] = &["default", "mono"];

impl Settings {
    /// Whether `name` is a built-in theme or one under `themes`.
    pub fn has_theme(&self, name: &str) -> bool {
        BUILTIN_THEMES.contains(&name) || self.themes.contains_key(name)
    }

    pub fn user_command(&self, name: &str) -> Option<&Command> {
        self.commands
            .get(name)
            .or_else(|| {
                self.commands
                    .values()
                    .find(|command| command.aliases.iter().any(|alias| alias == name))
            })
            .filter(|command| command.enabled)
    }
}

pub struct LoadedConfig {
    pub settings: Settings,
    pub path: PathBuf,
    pub sources: BTreeMap<String, PathBuf>,
    pub scope: ConfigScope,
    /// Every plugin found, including disabled ones.
    pub plugins: Vec<Plugin>,
}

#[derive(Clone)]
pub struct ConfigScope {
    path: PathBuf,
    entry: Option<PathBuf>,
    revisions: BTreeMap<PathBuf, Option<[u8; 32]>>,
}

impl ConfigScope {
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.revisions.keys().map(PathBuf::as_path)
    }

    pub fn validate(&self) -> Result<()> {
        let entry = if self.path.try_exists()? {
            Some(self.path.canonicalize()?)
        } else {
            None
        };
        ensure!(
            entry == self.entry,
            "configuration source changed. Reload or restart before continuing"
        );
        let mut changed = false;
        for (path, expected) in &self.revisions {
            let actual = if expected.is_none() && !path.try_exists()? {
                None
            } else {
                let content = read_text(path, MAX_CONFIG_BYTES)
                    .context("configuration source is no longer readable")?;
                Some(Sha256::digest(content.as_bytes()).into())
            };
            changed |= actual != *expected;
        }
        if changed && LoadedConfig::load(self.path.clone()).is_ok() {
            bail!("valid configuration changes are available. Reload or restart before continuing");
        }
        Ok(())
    }
}

/// The path with a leading `~` replaced by the home folder, or `None` when there is none.
pub(crate) fn expand_home(path: &Path) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => Some(env::home_dir()?.join(rest)),
        Err(_) => Some(path.to_owned()),
    }
}

impl LoadedConfig {
    pub fn load(path: PathBuf) -> Result<Self> {
        Self::load_with_connections(path, None)
    }

    /// Evaluate an alternate Lua file with the active saved provider registrations.
    pub fn preview(&self, candidate: PathBuf) -> Result<Settings> {
        let active = self.scope.entry.as_deref().unwrap_or(&self.path);
        let connections = connections_path(active);
        let preview = Self::load_with_connections(candidate, Some(connections.clone()))?;
        ensure!(
            preview.scope.entry.is_some(),
            "candidate configuration file does not exist"
        );
        ensure!(
            self.scope.revisions.get(&connections) == preview.scope.revisions.get(&connections),
            "saved connections changed while comparing settings. Run the comparison again"
        );
        Ok(preview.settings)
    }

    /// Evaluate the configuration as if its main file contained `text`.
    ///
    /// Imports, prompt files and saved connections resolve as they would for the saved file,
    /// so an edit can be validated before it replaces anything.
    pub fn load_edited(path: PathBuf, text: &str) -> Result<Self> {
        Self::load_from(path, None, Some(text))
    }

    fn load_with_connections(path: PathBuf, connections: Option<PathBuf>) -> Result<Self> {
        Self::load_from(path, connections, None)
    }

    fn load_from(
        path: PathBuf,
        connections: Option<PathBuf>,
        replacement: Option<&str>,
    ) -> Result<Self> {
        ensure!(
            path.extension().is_some_and(|extension| extension == "lua"),
            "configuration files use Lua and must have a .lua extension"
        );
        let mut sources = BTreeMap::new();
        let mut scope = ConfigScope {
            path: path.clone(),
            entry: if path.try_exists()? {
                Some(path.canonicalize()?)
            } else {
                None
            },
            revisions: BTreeMap::new(),
        };
        let mut value = defaults::bundled()?;
        let connections = connections
            .unwrap_or_else(|| connections_path(scope.entry.as_deref().unwrap_or(&path)));
        if connections.try_exists()? {
            let contents = read_text(&connections, MAX_CONFIG_BYTES)?;
            scope.revisions.insert(
                connections.clone(),
                Some(Sha256::digest(contents.as_bytes()).into()),
            );
            let overlay = serde_json::from_str::<ManagedConnections>(&contents)
                .context("read installed connections")?
                .overlay()?;
            record_sources(&overlay, "", &connections, &mut sources);
            merge(&mut value, overlay);
        } else {
            scope.revisions.insert(connections, None);
        }
        let file = match (&scope.entry, replacement) {
            (Some(file), _) => Some(file.clone()),
            (None, Some(_)) => Some(std::path::absolute(&path)?),
            (None, None) => None,
        };
        let overlay = match &file {
            Some(file) => {
                let root = file
                    .parent()
                    .context("configuration has no parent directory")?;
                let mut loader = Loader {
                    root,
                    sources: &mut sources,
                    revisions: &mut scope.revisions,
                    seen: HashSet::new(),
                    bytes: 0,
                    replacement: replacement.map(|text| (file.as_path(), text)),
                };
                Some(loader.load(file, 0)?)
            }
            None => None,
        };
        // Plugins come between the shipped settings and the user's, so the user can adjust
        // or disable what a plugin adds.
        let plugin_settings: PluginSettings = overlay
            .as_ref()
            .and_then(|overlay| overlay.get("plugins"))
            .map(|value| serde_json::from_value(value.clone()))
            .transpose()
            .context("validate plugins settings")?
            .unwrap_or_default();
        let config_root = std::path::absolute(file.as_deref().unwrap_or(&path))?
            .parent()
            .context("configuration has no parent directory")?
            .to_owned();
        let layer = plugins::load(
            &config_root,
            &plugin_settings,
            &value,
            &mut sources,
            &mut scope.revisions,
        )?;
        merge(&mut value, layer.value);
        if let Some(overlay) = overlay {
            if overlay.get("policies").is_some() {
                let base = value
                    .as_object_mut()
                    .context("invalid bundled configuration")?;
                base.remove("policies");
                if let Some(defaults) = base.get_mut("defaults").and_then(Value::as_object_mut) {
                    defaults.remove("policy");
                }
            }
            replace_redefined_commands(&mut value, &overlay);
            merge(&mut value, overlay);
        }
        inheritance::resolve_presets(&mut value, &mut sources)?;
        let mut settings: Settings = serde_json::from_value(value)
            .with_context(|| format!("validate {}", path.display()))?;
        // A policy that leaves the choice open follows the machine's command settings.
        let process = &settings.execution.process;
        for policy in settings.policies.values_mut() {
            if process.mode != ProcessMode::default() {
                policy.process_mode.get_or_insert(process.mode);
            }
            if process.network {
                policy.process_network.get_or_insert(true);
            }
        }
        settings.validate()?;
        Ok(Self {
            settings,
            path,
            sources,
            scope,
            plugins: layer.plugins,
        })
    }

    pub fn profile(&self, name: Option<&str>) -> Result<(String, Profile)> {
        let selected = name
            .map(str::to_owned)
            .or_else(|| env::var("ALSVITH_PROFILE").ok())
            .unwrap_or_else(|| self.settings.defaults.profile.clone());
        let profile = self
            .settings
            .profiles
            .get(&selected)
            .cloned()
            .with_context(|| format!("unknown profile {selected:?}"))?;
        Ok((selected, profile))
    }

    pub fn agent(&self, name: &str) -> Result<&Agent> {
        self.settings
            .agents
            .get(name)
            .with_context(|| format!("unknown agent {name:?}"))
    }

    pub fn provider(
        &self,
        profile: &Profile,
        model_override: Option<&str>,
    ) -> Result<(String, ProviderConfig)> {
        self.provider_with_override(profile, None, model_override)
    }

    pub fn provider_id<'a>(
        &'a self,
        profile: &'a Profile,
        provider_override: Option<&'a str>,
    ) -> Result<&'a str> {
        provider_override
            .or(profile.provider.as_deref())
            .or_else(|| {
                self.settings
                    .profiles
                    .get("general")
                    .and_then(|p| p.provider.as_deref())
            })
            .or_else(|| {
                self.settings
                    .providers
                    .keys()
                    .next()
                    .filter(|_| self.settings.providers.len() == 1)
                    .map(String::as_str)
            })
            .context("no model provider selected. Run `alsvth setup` or configure a profile")
    }

    pub fn provider_with_override(
        &self,
        profile: &Profile,
        provider_override: Option<&str>,
        model_override: Option<&str>,
    ) -> Result<(String, ProviderConfig)> {
        let id = self.provider_id(profile, provider_override)?;
        let mut provider = self
            .settings
            .providers
            .get(id)
            .with_context(|| format!("unknown provider {id:?}"))?
            .clone();
        if let Some(model) = model_override
            .map(str::to_owned)
            .or_else(|| env::var("ALSVITH_MODEL").ok())
            && model != provider.model
        {
            provider.model = model;
            provider.reasoning_efforts = None;
            provider.reasoning_token_budget = None;
        }
        Ok((id.to_owned(), provider))
    }

    /// The entries named in `provider.fallback`, in its order.
    pub fn fallbacks(&self, provider: &ProviderConfig) -> Result<Vec<(String, ProviderConfig)>> {
        provider
            .fallback
            .iter()
            .map(|id| {
                let entry = self
                    .settings
                    .providers
                    .get(id)
                    .with_context(|| format!("unknown fallback provider {id:?}"))?;
                Ok((id.clone(), entry.clone()))
            })
            .collect()
    }

    pub fn effort(&self, agent: &Agent, requested: Option<ReasoningEffort>) -> ReasoningEffort {
        requested
            .or(agent.effort)
            .unwrap_or(self.settings.defaults.effort)
    }

    pub fn print_value(&self, field: &str) -> Result<(String, Option<&Path>)> {
        let mut parts = field.splitn(4, '.');
        let (value, tail, inherited_source) =
            match (parts.next(), parts.next(), parts.next(), parts.next()) {
                (Some("profiles"), Some(name), Some(section @ ("mcp" | "skills")), rest) => {
                    let profile = self
                        .settings
                        .profiles
                        .get(name)
                        .with_context(|| format!("unknown profile {name:?}"))?;
                    let extensions = self.settings.extensions(profile)?;
                    let value = if section == "mcp" {
                        serde_json::to_value(extensions.mcp)?
                    } else {
                        serde_json::to_value(extensions.skills)?
                    };
                    let inherited = field.splitn(3, '.').nth(2).unwrap_or(section);
                    let source =
                        if section == "mcp" && profile.mcp.as_ref().is_some_and(Value::is_null) {
                            self.sources.get(&format!("profiles.{name}.mcp"))
                        } else {
                            self.sources.get(inherited)
                        };
                    (value, rest, source)
                }
                _ => (serde_json::to_value(&self.settings)?, Some(field), None),
            };
        let mut current = &value;
        for key in tail.into_iter().flat_map(|rest| rest.split('.')) {
            current = current
                .get(key)
                .with_context(|| format!("unknown configuration field {field:?}"))?;
        }
        Ok((
            lua::expression(current),
            self.sources
                .get(field)
                .or(inherited_source)
                .map(PathBuf::as_path),
        ))
    }

    pub fn as_lua(&self) -> Result<String> {
        let mut settings = self.settings.clone();
        if let Some(root) = self.scope.entry.as_deref().and_then(Path::parent) {
            for agent in settings.agents.values_mut() {
                if let Some(path) = agent.system_prompt_file.as_mut() {
                    *path = path.strip_prefix(root)?.to_owned();
                }
            }
            for profile in settings.profiles.values_mut() {
                for agent in profile.agent_overrides.values_mut() {
                    if let Some(path) = agent.get("system_prompt_file").and_then(Value::as_str) {
                        let relative = Path::new(path).strip_prefix(root)?;
                        agent.insert(
                            "system_prompt_file".into(),
                            Value::String(relative.to_string_lossy().into_owned()),
                        );
                    }
                }
            }
        }
        settings.as_lua()
    }

    pub fn instructions(&self, agent: &Agent) -> Result<String> {
        let mut text = agent.instructions.clone();
        if let Some(file) = &agent.system_prompt_file {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&read_text(file, 32 * 1024).context("read agent instructions")?);
        }
        Ok(text)
    }

    /// The folder that holds the main configuration file.
    pub fn directory(&self) -> PathBuf {
        self.scope
            .entry
            .as_deref()
            .unwrap_or(&self.path)
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .to_owned()
    }

    pub fn skills(
        &self,
        settings: skills::Discovery,
        workspace: Option<crate::workspace::Workspace>,
        workspace_reads: bool,
        overrides: skills::Overrides,
    ) -> skills::Library {
        skills::Library::for_config(self.scope.entry.as_deref().unwrap_or(&self.path))
            .with_discovery(settings, workspace, workspace_reads, overrides)
            .with_plugins(
                self.plugins
                    .iter()
                    .filter(|plugin| plugin.enabled)
                    .filter_map(Plugin::skills_directory)
                    .collect(),
            )
    }
}

pub fn config_path() -> PathBuf {
    env::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".alsvith")
        .join("config.lua")
}

pub fn data_path() -> PathBuf {
    let path = if cfg!(windows) {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::home_dir().map(|home| home.join(".local/share")))
    };
    path.unwrap_or_else(|| PathBuf::from(".")).join("alsvith")
}

pub fn read_text(path: &Path, limit: usize) -> Result<String> {
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "{} is not a regular file",
        path.display()
    );
    let mut body = String::new();
    file.take((limit + 1) as u64).read_to_string(&mut body)?;
    ensure!(
        body.len() <= limit,
        "{} exceeds {limit} bytes",
        path.display()
    );
    Ok(body)
}

fn constrained_path(root: &Path, relative: &Path) -> Result<PathBuf> {
    ensure!(
        relative
            .components()
            .all(|part| matches!(part, Component::Normal(_))),
        "path must be relative and contain no traversal"
    );
    let root = root.canonicalize()?;
    let path = root.join(relative).canonicalize()?;
    ensure!(
        path.starts_with(root),
        "configuration path escapes its directory"
    );
    Ok(path)
}

struct Loader<'a> {
    root: &'a Path,
    sources: &'a mut BTreeMap<String, PathBuf>,
    revisions: &'a mut BTreeMap<PathBuf, Option<[u8; 32]>>,
    seen: HashSet<PathBuf>,
    bytes: usize,
    /// Text to evaluate in place of one file's saved contents.
    replacement: Option<(&'a Path, &'a str)>,
}

impl Loader<'_> {
    fn load(&mut self, path: &Path, depth: usize) -> Result<Value> {
        ensure!(
            depth <= 16 && self.seen.len() < 64,
            "configuration imports exceed limits"
        );
        ensure!(
            self.seen.insert(path.to_path_buf()),
            "configuration import is cyclic or repeated: {}",
            path.display()
        );
        ensure!(
            path.extension().is_some_and(|extension| extension == "lua"),
            "configuration imports must be Lua files"
        );
        let limit = MAX_CONFIG_BYTES.saturating_sub(self.bytes);
        let text = match self.replacement {
            Some((file, text)) if file == path => {
                ensure!(
                    text.len() <= limit,
                    "{} exceeds {limit} bytes",
                    path.display()
                );
                text.to_owned()
            }
            _ => read_text(path, limit)?,
        };
        self.bytes += text.len();
        self.revisions.insert(
            path.to_path_buf(),
            Some(Sha256::digest(text.as_bytes()).into()),
        );
        let mut table: Map<String, Value> = lua::read_user(&text, &path.to_string_lossy())?;
        let imports: Vec<String> = table
            .remove("imports")
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default();
        let parent = path
            .parent()
            .context("configuration file has no parent directory")?;
        let mut value = Value::Object(Map::new());
        for import in imports {
            let file = constrained_path(self.root, &parent.strip_prefix(self.root)?.join(import))?;
            merge(&mut value, self.load(&file, depth + 1)?);
        }
        if let Some(agents) = table.get_mut("agents").and_then(Value::as_object_mut) {
            resolve_prompt_files(agents, self.root, parent)?;
        }
        if let Some(profiles) = table.get_mut("profiles").and_then(Value::as_object_mut) {
            for profile in profiles.values_mut() {
                if let Some(agents) = profile
                    .get_mut("agent_overrides")
                    .and_then(Value::as_object_mut)
                {
                    resolve_prompt_files(agents, self.root, parent)?;
                }
            }
        }
        let own = Value::Object(table);
        record_sources(&own, "", path, self.sources);
        merge(&mut value, own);
        Ok(value)
    }
}

fn resolve_prompt_files(agents: &mut Map<String, Value>, root: &Path, parent: &Path) -> Result<()> {
    for agent in agents.values_mut().filter_map(Value::as_object_mut) {
        if let Some(relative) = agent.get("system_prompt_file").and_then(Value::as_str) {
            let file = constrained_path(root, &parent.strip_prefix(root)?.join(relative))?;
            agent.insert(
                "system_prompt_file".into(),
                Value::String(file.to_string_lossy().into_owned()),
            );
        }
    }
    Ok(())
}

fn merge(base: &mut Value, overlay: Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (key, value) in overlay {
                match base.get_mut(&key) {
                    Some(prior) => merge(prior, value),
                    None => {
                        base.insert(key, value);
                    }
                }
            }
        }
        (base, overlay) => *base = overlay,
    }
}

/// A user command that names its `kind` replaces the shipped command of the same name, so
/// the fields of the shipped kind do not carry over. One without `kind` adjusts it.
fn replace_redefined_commands(base: &mut Value, overlay: &Value) {
    let shipped = base.get_mut("commands").and_then(Value::as_object_mut);
    let own = overlay.get("commands").and_then(Value::as_object);
    if let (Some(shipped), Some(own)) = (shipped, own) {
        shipped.retain(|name, _| {
            own.get(name)
                .is_none_or(|entry| entry.get("kind").is_none())
        });
    }
}

fn record_sources(
    value: &Value,
    prefix: &str,
    path: &Path,
    origins: &mut BTreeMap<String, PathBuf>,
) {
    if let Some(table) = value.as_object() {
        for (key, value) in table {
            let full = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            record_sources(value, &full, path, origins);
        }
    } else {
        origins.insert(prefix.to_owned(), path.to_path_buf());
    }
}
