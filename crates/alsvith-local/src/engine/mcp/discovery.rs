use std::collections::BTreeMap;

use anyhow::Result;

use super::{Engine, McpInfo, McpState, can_expose_tools, selection_blocker};
use crate::mcp::{RemoteServer, ServerConfig, ServerSelection};

impl Engine {
    pub(super) async fn discover_mcp_servers(
        &self,
        overrides: &BTreeMap<String, ServerSelection>,
        reconnect: bool,
    ) -> (Vec<RemoteServer>, Vec<McpInfo>) {
        let outcomes =
            futures_util::future::join_all(self.extensions.mcp.iter().map(|(id, server)| {
                self.discover_mcp_server(id, server, overrides.get(id), reconnect)
            }))
            .await;
        let mut remotes = Vec::new();
        let mut catalog = Vec::with_capacity(outcomes.len());
        for (remote, info) in outcomes {
            remotes.extend(remote);
            catalog.push(info);
        }
        (remotes, catalog)
    }

    async fn discover_mcp_server(
        &self,
        id: &str,
        server: &ServerConfig,
        selected: Option<&ServerSelection>,
        reconnect: bool,
    ) -> (Option<RemoteServer>, McpInfo) {
        let mut info = McpInfo {
            id: id.to_owned(),
            transport: server.transport(),
            destination: server.destination(id),
            state: McpState::Withheld,
            filter: server.tools.clone(),
            allowed_tools: Vec::new(),
            exposed_tools: Vec::new(),
            watch_tool_list: server.watch_tool_list,
            startup_timeout_sec: server.startup_timeout_sec,
            tool_timeout_sec: server.tool_timeout_sec,
            prompts: Vec::new(),
            prompt_error: None,
            resources: Vec::new(),
            resource_error: None,
            error: None,
        };
        match selection_blocker(server, selected, self.mcp_base()) {
            Ok(Some(state)) => {
                info.state = state;
                return (None, info);
            }
            Err(error) => {
                info.state = McpState::Unavailable;
                info.error = Some(format!("{error:#}"));
                return (None, info);
            }
            Ok(None) => {}
        }
        if server.command.is_some() && !self.toolbox.stdio_allowed(self.toolbox.policy()) {
            info.state = McpState::WorkspacePathPolicy;
            return (None, info);
        }
        if self.model.has_tools()
            && can_expose_tools(
                id,
                &server.tools,
                self.settings.tools.as_ref(),
                self.toolbox.policy(),
            )
        {
            match self.connect_mcp_server(id, server, reconnect).await {
                Ok(connection) => {
                    info.state = McpState::Connected;
                    return (Some(connection), info);
                }
                Err(error) => {
                    info.state = McpState::Unavailable;
                    info.error = Some(format!("{error:#}"));
                }
            }
        }
        (None, info)
    }

    async fn connect_mcp_server(
        &self,
        id: &str,
        config: &ServerConfig,
        reconnect: bool,
    ) -> Result<RemoteServer> {
        if !reconnect {
            if let Some(server) = self
                .toolbox
                .remote()
                .iter()
                .find(|server| server.reusable(id, config))
            {
                return server.refresh_catalog().await;
            }
            if let Some(pool) = &self.mcp_pool {
                return pool.connect(id, config, self.mcp_base()).await;
            }
        }
        RemoteServer::connect(id, config, self.mcp_base()).await
    }
}
