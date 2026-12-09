use alsvith_local::{
    engine::{Invocation, McpState},
    mcp::ResourceMention,
};
use anyhow::Result;
use uuid::Uuid;

use super::{Controller, McpUpdate, Page, Preset, Update};
use crate::{
    safe_text,
    tui::{
        entry::Entry,
        picker::{Choice, Selection},
    },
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
                let mut detail = if server.state == McpState::CatalogChanged {
                    format!("{state} · {transport}")
                } else {
                    format!("{state} · {count} {noun} · {transport}")
                };
                match server.prompts.len() {
                    0 => {}
                    1 => detail.push_str(" · 1 prompt"),
                    count => detail.push_str(&format!(" · {count} prompts")),
                }
                match server.resources.len() {
                    0 => {}
                    1 => detail.push_str(" · 1 resource"),
                    count => detail.push_str(&format!(" · {count} resources")),
                }
                Choice {
                    primary: server.id.clone(),
                    detail,
                    select: Selection::McpServer(server.id),
                }
            })
            .collect()
    }

    /// Fetches the prompt behind `/SERVER:PROMPT` and sends its text as a turn.
    pub(super) fn fetch_mcp_prompt(&mut self, command: &str, argument: &str) {
        let session = self.current;
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        let (command, argument) = (command.to_owned(), argument.to_owned());
        self.set_notice(format!("Fetching /{}", safe_text(&command)));
        tokio::spawn(async move {
            let result = engine.mcp_prompt(&command, &argument).await;
            let _ = tx.send(Update::Prompt(session, command, result));
        });
    }

    pub(super) fn mcp_prompt_loaded(
        &mut self,
        session: Uuid,
        command: &str,
        result: Result<String>,
    ) {
        let text = match result {
            Ok(text) => text,
            Err(error) => {
                // A reason can be longer than the status line, so the transcript keeps it whole.
                if let Some(view) = self.sessions.get_mut(&session) {
                    view.follow_latest();
                    view.timeline_mut().push(Entry::content(
                        format!("/{} not sent", safe_text(command)),
                        &safe_text(&format!("{error:#}")),
                        false,
                    ));
                    view.notice = format!("/{} was not sent", safe_text(command));
                }
                return;
            }
        };
        if session == self.current {
            self.set_notice(String::new());
            self.queue_or_start(Invocation {
                prompt: text,
                ..Invocation::default()
            });
        } else if let Some(view) = self.sessions.get_mut(&session) {
            // The conversation changed while the prompt was fetched, so keep it for later.
            view.editor.set(text);
            view.notice = format!("/{} is ready in the draft", safe_text(command));
        }
    }

    /// Reads the resource behind `@SERVER:NAME` and puts its text in the draft.
    pub(super) fn read_mcp_resource(&mut self, mention: String) {
        let session = self.current;
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        self.set_notice(format!("Reading @{}", safe_text(&mention)));
        tokio::spawn(async move {
            let result = engine.mcp_resource(&mention).await;
            let _ = tx.send(Update::Resource(session, mention, result));
        });
    }

    pub(super) fn mcp_resource_loaded(
        &mut self,
        session: Uuid,
        mention: &str,
        result: Result<(ResourceMention, String)>,
    ) {
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        let shown = safe_text(mention);
        let (entry, text) = match result {
            Ok(read) => read,
            Err(error) => {
                view.follow_latest();
                view.timeline_mut().push(Entry::content(
                    format!("@{shown} not read"),
                    &safe_text(&format!("{error:#}")),
                    false,
                ));
                view.notice = format!("@{shown} was not read");
                return;
            }
        };
        let text = text.trim_end();
        let placeholder = view
            .engine
            .config
            .settings
            .ui
            .mentions
            .resource_placeholder
            .replace("{mention}", &entry.mention)
            .replace("{lines}", &text.lines().count().to_string());
        let block = format!(
            "Contents of the MCP resource {} from {}:\n{text}\n",
            entry.resource.uri, entry.server
        );
        view.editor.insert_block(placeholder, block);
        view.editor.insert(" ");
        view.notice = format!("@{shown} is in the draft");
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
        if !server.prompts.is_empty() {
            let commands: Vec<_> = server
                .prompts
                .iter()
                .map(|prompt| format!("/{id}:{prompt}"))
                .collect();
            body.push_str(&format!("\n\nPrompt commands\n{}", names(&commands)));
        }
        if let Some(error) = &server.prompt_error {
            body.push_str(&format!("\n\nPrompts unavailable: {error}"));
        }
        if !server.resources.is_empty() {
            let mentions: Vec<_> = server
                .resources
                .iter()
                .map(|resource| format!("@{id}:{resource}"))
                .collect();
            body.push_str(&format!("\n\nResources\n{}", names(&mentions)));
        }
        if let Some(error) = &server.resource_error {
            body.push_str(&format!("\n\nResources unavailable: {error}"));
        }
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
            diff: false,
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
