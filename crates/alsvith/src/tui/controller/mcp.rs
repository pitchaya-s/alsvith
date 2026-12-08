use alsvith_local::engine::McpState;

use super::{Controller, McpUpdate, Page, Preset};
use crate::{
    safe_text,
    tui::picker::{Choice, Selection},
};

impl Controller {
    pub(super) fn mcp_choices(&self) -> Vec<Choice> {
        self.session()
            .engine
            .mcp_inventory()
            .map(|server| {
                let count = server.exposed_tools.len();
                let noun = if count == 1 { "tool" } else { "tools" };
                let state = server.state.label();
                let transport = server.transport.label();
                let detail = if server.state == McpState::CatalogChanged {
                    format!("{state} · {transport}")
                } else {
                    format!("{state} · {count} {noun} · {transport}")
                };
                Choice {
                    primary: server.id.clone(),
                    detail,
                    select: Selection::McpServer(server.id),
                }
            })
            .collect()
    }

    pub(super) fn inspect_mcp(&mut self, id: &str) {
        let Some(server) = self
            .session()
            .engine
            .mcp_inventory()
            .find(|server| server.id == id)
        else {
            return;
        };
        let mut body = format!(
            "{} · {}\n{}\n{}s startup · {}s per tool\n\nSelected MCP tools\n{}\n\nExposed tools\n{}",
            server.state.label(),
            server.transport.label(),
            server.destination,
            server.startup_timeout_sec,
            server.tool_timeout_sec,
            names(&server.allowed_tools),
            names(&server.exposed_tools)
        );
        if let Some(error) = &server.error {
            body.push_str(&format!("\n\n{error}"));
        }
        if server.state == McpState::DefinitionChanged {
            body.push_str("\n\nThe saved selection applies to an earlier definition. Toggle the server to enable this definition.");
        }
        self.set_page(Some(Page::Detail {
            title: format!("MCP · {id}"),
            body: safe_text(&body),
            scroll: 0,
        }));
    }

    pub(super) fn toggle_mcp(&mut self, id: &str) {
        let preset = Preset::Mcp(McpUpdate::Selection);
        if !self.preset_idle(preset) {
            return;
        }
        let session = self.session();
        let Some(server) = session
            .engine
            .mcp_inventory()
            .find(|server| server.id == id)
        else {
            return;
        };
        let enabled = match server.state {
            McpState::Connected
            | McpState::CatalogChanged
            | McpState::Unavailable
            | McpState::Withheld
            | McpState::WorkspacePathPolicy => false,
            McpState::DisabledInConfig
            | McpState::DisabledInSession
            | McpState::DefinitionChanged => true,
        };
        let choice = session.engine.mcp_selection(id, enabled);
        let mut options = session.options.clone();
        self.dismiss();
        match choice {
            Ok(choice) => {
                options.tool_selection.mcp.insert(id.into(), choice);
                self.load_preset(preset, options);
            }
            Err(error) => self.set_notice(safe_text(&format!("MCP update rejected · {error:#}"))),
        }
    }

    pub(super) fn reconnect_mcp(&mut self) {
        let preset = Preset::Mcp(McpUpdate::Reconnect);
        if !self.preset_idle(preset) {
            return;
        }
        let options = self.session().options.clone();
        self.dismiss();
        self.load_preset(preset, options);
    }
}

fn names(tools: &[String]) -> String {
    if tools.is_empty() {
        "None".into()
    } else {
        tools.join("\n")
    }
}
