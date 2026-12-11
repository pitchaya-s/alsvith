mod authority;
mod discovery;
mod pool;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use alsvith_core::Rule;
use anyhow::{Context, Result};
use serde::Serialize;

use super::{ConnectionNotice, Engine};
use crate::{
    config::{Policy, ToolFilter},
    mcp::{
        PromptCommand, ResourceMention, ServerConfig, ServerSelection, TransportKind, scoped_name,
        scoped_parts,
    },
    tools::tool_selected,
};

pub(super) use pool::McpPool;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum McpState {
    Connected,
    DisabledInConfig,
    DisabledInSession,
    DefinitionChanged,
    CatalogChanged,
    WorkspacePathPolicy,
    Withheld,
    Unavailable,
}

impl McpState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Connected => "Connected",
            Self::DisabledInConfig => "Disabled in Lua",
            Self::DisabledInSession => "Disabled in session",
            Self::DefinitionChanged => "Changed · enable again",
            Self::CatalogChanged => "Tool list changed",
            Self::WorkspacePathPolicy => "Stdio withheld by workspace path policy",
            Self::Withheld => "Withheld by tool selection, policy or provider",
            Self::Unavailable => "Connection failed",
        }
    }
}

#[derive(Clone, Serialize)]
pub struct McpInfo {
    pub id: String,
    pub transport: TransportKind,
    pub destination: String,
    pub state: McpState,
    pub filter: ToolFilter,
    pub allowed_tools: Vec<String>,
    pub exposed_tools: Vec<String>,
    pub watch_tool_list: bool,
    pub startup_timeout_sec: u64,
    pub tool_timeout_sec: u64,
    /// Prompts the server offers as slash commands.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub prompts: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_error: Option<String>,
    /// Resources the server offers as `@SERVER:NAME` mentions.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Engine {
    /// Checks a client declaration against the operator's effective MCP configuration.
    pub fn configured_stdio(
        &self,
        id: &str,
        command: &[String],
        environment: &BTreeMap<String, String>,
    ) -> bool {
        self.extensions.mcp.get(id).is_some_and(|server| {
            server.enabled
                && server.command.as_deref() == Some(command)
                && &server.env == environment
        })
    }

    /// The prompts of the connected servers, named as slash commands.
    pub fn mcp_prompts(&self) -> &[PromptCommand] {
        self.toolbox.prompt_commands()
    }

    /// Fetches the prompt behind `/SERVER:PROMPT` with the words after it as its arguments,
    /// and returns the text to send as a turn.
    pub async fn mcp_prompt(&self, command: &str, argument: &str) -> Result<String> {
        let entry = self
            .mcp_prompts()
            .iter()
            .find(|entry| entry.command == command)
            .with_context(|| format!("unknown or disabled command {command:?}"))?;
        let remote = self
            .toolbox
            .remote()
            .iter()
            .find(|remote| remote.id() == entry.server)
            .with_context(|| format!("MCP server {} is not connected", entry.server))?;
        let arguments = crate::mcp::parse_arguments(command, &entry.prompt, argument)?;
        remote
            .prompt(&entry.prompt.name, &arguments)
            .await
            .with_context(|| format!("/{command}"))
    }

    /// The resources of the connected servers, named as `SERVER:NAME` mentions.
    pub fn mcp_resources(&self) -> &[ResourceMention] {
        self.toolbox.resource_mentions()
    }

    /// Reads the resource behind the mention `SERVER:NAME` and returns its text.
    pub async fn mcp_resource(&self, mention: &str) -> Result<(ResourceMention, String)> {
        let entry = self
            .mcp_resources()
            .iter()
            .find(|entry| entry.mention == mention)
            .with_context(|| format!("no MCP resource @{mention}"))?;
        let remote = self
            .toolbox
            .remote()
            .iter()
            .find(|remote| remote.id() == entry.server)
            .with_context(|| format!("MCP server {} is not connected", entry.server))?;
        let text = remote
            .resource(&entry.resource.uri)
            .await
            .with_context(|| format!("@{mention}"))?;
        Ok((entry.clone(), text))
    }

    pub fn mcp_inventory(&self) -> impl Iterator<Item = McpInfo> + '_ {
        self.mcp_catalog
            .iter()
            .flatten()
            .cloned()
            .map(|server| self.mcp_status(server))
    }

    pub(super) fn mcp_discovery_pending(&self) -> bool {
        self.mcp_catalog.is_none() && !self.extensions.mcp.is_empty()
            || self
                .toolbox
                .remote()
                .iter()
                .any(|server| server.refresh_pending())
    }

    fn mcp_status(&self, mut server: McpInfo) -> McpInfo {
        let Some(remote) = self
            .toolbox
            .remote()
            .iter()
            .find(|remote| remote.id() == server.id)
            .filter(|_| server.state == McpState::Connected)
            .map(|remote| remote.latest())
        else {
            return server;
        };
        if remote.is_stdio() && !self.toolbox.stdio_allowed(self.toolbox.policy()) {
            server.state = McpState::WorkspacePathPolicy;
            return server;
        }
        server.allowed_tools = remote.names().map(|(_, name)| name.to_owned()).collect();
        server.allowed_tools.sort_unstable();
        server.prompts = remote
            .prompts()
            .iter()
            .map(|prompt| prompt.name.clone())
            .collect();
        server.prompt_error = remote.prompt_error().map(str::to_owned);
        server.resources = remote
            .resources()
            .iter()
            .map(|resource| resource.name.clone())
            .collect();
        server.resource_error = remote.resource_error().map(str::to_owned);
        if !remote.is_open() {
            server.state = McpState::Unavailable;
            server.error = Some(
                match server.transport {
                    TransportKind::Stdio => "MCP command closed. Reconnect to start it again.",
                    TransportKind::StreamableHttp => {
                        "MCP HTTP session expired. Reconnect to open a new session."
                    }
                }
                .into(),
            );
        } else if remote.catalog_changed() {
            server.state = McpState::CatalogChanged;
            server.error =
                Some("The next admitted turn will request the updated tool list.".into());
        } else {
            server.exposed_tools = remote
                .names()
                .map(|(name, _)| name)
                .filter(|name| self.toolbox.mcp_access(&remote, name).is_ok())
                .map(str::to_owned)
                .collect();
        }
        server
    }

    pub fn set_disabled_tools(&mut self, disabled: &BTreeSet<String>) {
        self.toolbox.set_disabled_tools(disabled);
        self.preset.disabled_tools.clone_from(disabled);
    }

    pub(super) fn retain_permitted_mcp_connections(&mut self) {
        let remote = self
            .toolbox
            .remote()
            .iter()
            .filter(|connection| {
                let id = connection.id();
                self.extensions.mcp.get(id).is_some_and(|server| {
                    if server.command.is_some()
                        && !self.toolbox.stdio_allowed(self.toolbox.policy())
                    {
                        return false;
                    }
                    can_expose_tools(
                        id,
                        &server.tools,
                        self.settings.tools.as_ref(),
                        self.toolbox.policy(),
                    )
                })
            })
            .cloned()
            .collect();
        self.toolbox.set_remote(remote);
    }

    pub fn mcp_selection(&self, id: &str, enabled: bool) -> Result<ServerSelection> {
        let server = self
            .extensions
            .mcp
            .get(id)
            .with_context(|| format!("unknown MCP server {id:?}"))?;
        if enabled {
            Ok(ServerSelection::Enabled {
                definition: server.definition_fingerprint(self.mcp_base())?,
            })
        } else {
            Ok(ServerSelection::Disabled)
        }
    }

    pub fn set_mcp_selections(&mut self, selections: &BTreeMap<String, ServerSelection>) {
        self.preset.mcp.clone_from(selections);
    }

    fn mcp_base(&self) -> &Path {
        self.toolbox
            .workspace()
            .map(|workspace| workspace.root())
            .or_else(|| {
                self.config
                    .path
                    .parent()
                    .filter(|directory| directory.is_dir())
            })
            .unwrap_or_else(|| Path::new("."))
    }

    pub async fn refresh_mcp(&mut self, reconnect: bool) {
        let overrides = self.preset.mcp.clone();
        self.discover_mcp(&overrides, reconnect).await;
    }

    async fn discover_mcp(
        &mut self,
        overrides: &BTreeMap<String, ServerSelection>,
        reconnect: bool,
    ) {
        let (remote, catalog) = self.discover_mcp_servers(overrides, reconnect).await;
        self.connection_notices
            .retain(|notice| !matches!(notice, ConnectionNotice::McpUnavailable { .. }));
        self.connection_notices
            .extend(catalog.iter().filter_map(|server| {
                server
                    .error
                    .as_ref()
                    .map(|error| ConnectionNotice::McpUnavailable {
                        server: server.id.clone(),
                        summary: error.clone(),
                    })
            }));
        self.toolbox.set_remote(remote);
        self.mcp_catalog = Some(catalog);
    }
}

fn selection_blocker(
    config: &ServerConfig,
    selected: Option<&ServerSelection>,
    base: &Path,
) -> Result<Option<McpState>> {
    Ok(match selected {
        Some(ServerSelection::Disabled) => Some(McpState::DisabledInSession),
        Some(ServerSelection::Enabled { definition }) => (config.definition_fingerprint(base)?
            != *definition)
            .then_some(McpState::DefinitionChanged),
        None => (!config.enabled).then_some(McpState::DisabledInConfig),
    })
}

fn can_expose_tools(
    id: &str,
    server: &ToolFilter,
    profile: Option<&ToolFilter>,
    policy: &Policy,
) -> bool {
    if policy.integration == Rule::Deny {
        return false;
    }
    let permits = |name: &str| {
        let scoped = scoped_name(id, name);
        server.selects(name)
            && policy.mcp_rule(id, name) != Rule::Deny
            && policy.tool_rules.catalog_rule(&scoped) != Rule::Deny
            && tool_selected(profile, &scoped)
    };
    if !server.defaults_on() {
        return server.include.iter().any(|name| permits(name));
    }
    if policy.mcp_default(id) == Rule::Deny {
        return policy
            .mcp
            .get(id)
            .is_some_and(|policy| policy.tools.keys().any(|name| permits(name)));
    }
    profile
        .filter(|filter| !filter.defaults_on())
        .is_none_or(|filter| {
            filter.include.iter().any(|name| {
                filter.selects(name)
                    && policy.tool_rules.catalog_rule(name) != Rule::Deny
                    && scoped_parts(name).is_some_and(|(server, raw)| {
                        server == id && (raw.starts_with("h_") || permits(raw))
                    })
            })
        })
}
