mod serve;

use std::{
    io::{self, Write},
    path::PathBuf,
};

use alsvith_local::engine::Options;
use anyhow::{Context, Result};
use clap::Subcommand;
use uuid::Uuid;

use crate::{load_for_delivery, safe_text};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Report connection status for configured servers.
    List {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the destination, status, exposed tool names and prompt commands for one server.
    Show {
        name: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Serve Alsvith as an MCP server on standard input and output, with one tool that
    /// takes a task.
    Serve,
}

pub(crate) async fn run(
    command: Command,
    config: PathBuf,
    data: PathBuf,
    options: Options,
    ask_key: bool,
    session: Option<Uuid>,
) -> Result<()> {
    if matches!(command, Command::Serve) {
        serve::check(ask_key, session)?;
        return serve::serve(config, data, options).await;
    }
    let engine = load_for_delivery(config, data, &options, ask_key, session).await?;
    let mut out = io::stdout().lock();
    match command {
        Command::Serve => {}
        Command::List { json } => {
            let servers: Vec<_> = engine.mcp_inventory().collect();
            if json {
                writeln!(out, "{}", serde_json::to_string(&servers)?)?;
            } else if servers.is_empty() {
                writeln!(out, "No MCP servers configured.")?;
            } else {
                for entry in &servers {
                    let count = entry.exposed_tools.len();
                    let noun = if count == 1 { "tool" } else { "tools" };
                    writeln!(
                        out,
                        "{} · {} · {count} {noun}",
                        entry.id,
                        entry.state.label(),
                    )?;
                }
            }
        }
        Command::Show { name, json } => {
            let entry = engine
                .mcp_inventory()
                .find(|entry| entry.id == name)
                .with_context(|| format!("unknown MCP server {name:?}"))?;
            if json {
                writeln!(out, "{}", serde_json::to_string(&entry)?)?;
            } else {
                writeln!(
                    out,
                    "{} · {} · {}\n{}",
                    entry.id,
                    entry.state.label(),
                    entry.transport.label(),
                    safe_text(&entry.destination)
                )?;
                for tool in &entry.exposed_tools {
                    writeln!(out, "{}", safe_text(tool))?;
                }
                for prompt in &entry.prompts {
                    writeln!(out, "/{}:{}", entry.id, safe_text(prompt))?;
                }
                if let Some(error) = &entry.prompt_error {
                    writeln!(out, "Prompts unavailable: {}", safe_text(error))?;
                }
                for resource in &entry.resources {
                    writeln!(out, "@{}:{}", entry.id, safe_text(resource))?;
                }
                if let Some(error) = &entry.resource_error {
                    writeln!(out, "Resources unavailable: {}", safe_text(error))?;
                }
                if let Some(error) = &entry.error {
                    writeln!(out, "{}", safe_text(error))?;
                }
            }
        }
    }
    Ok(())
}
