use std::{
    io::{self, Write},
    path::PathBuf,
};

use alsvith_local::{engine::Engine, tools::ToolInfo};
use anyhow::{Context, Result};
use clap::Subcommand;

use crate::{review_text, safe_text};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Inspect effective access for one workspace-relative file.
    Path {
        path: PathBuf,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List tools exposed to the selected model and profile.
    List {
        /// Output the effective catalog as JSON.
        #[arg(long)]
        json: bool,
        /// Include disabled tools and their current blockers.
        #[arg(long)]
        all: bool,
    },
    /// Inspect a tool's schema and current access decision.
    Show {
        name: String,
        /// Output the selected tool as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Evaluate policy for a tool and a JSON object of proposed arguments.
    Check {
        name: String,
        arguments: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn inspect(engine: &Engine, command: Command) -> Result<()> {
    for notice in &engine.connection_notices {
        eprintln!("{}", safe_text(&notice.to_string()));
    }
    let mut stdout = io::stdout().lock();
    match command {
        Command::Path { path, json } => {
            let access = engine.file_access(&path)?;
            if json {
                serde_json::to_writer(&mut stdout, &access)?;
                writeln!(stdout)?;
            } else {
                writeln!(
                    stdout,
                    "{} · read {:?} · edit {:?} · replace {:?} · patch {:?}",
                    safe_text(&path.to_string_lossy()),
                    access.read,
                    access.edit,
                    access.replace,
                    access.patch
                )?;
                writeln!(
                    stdout,
                    "Automatic reads {} · explicit attachment {}",
                    if access.automatic_read {
                        "allowed"
                    } else {
                        "withheld"
                    },
                    if access.attachment {
                        "allowed"
                    } else {
                        "withheld"
                    }
                )?;
                if let Some(reason) = access.blocked {
                    writeln!(stdout, "{}", safe_text(&reason))?;
                }
                if access.argument_policy {
                    writeln!(
                        stdout,
                        "Use tools check to evaluate the full input, including argument rules."
                    )?;
                }
            }
        }
        Command::List { json, all } => {
            let catalog = engine.tool_catalog(all);
            if json {
                serde_json::to_writer(&mut stdout, &catalog)?;
                writeln!(stdout)?;
            } else if catalog.is_empty() {
                writeln!(stdout, "No tools are exposed for the current selection.")?;
            } else {
                for tool in &catalog {
                    write_entry(&mut stdout, tool)?;
                }
            }
        }
        Command::Show { name, json } => {
            let tool = engine
                .tool_catalog(true)
                .into_iter()
                .find(|tool| tool.specification.name == name)
                .with_context(|| format!("unknown tool {name:?} in the current catalog"))?;
            if json {
                serde_json::to_writer(&mut stdout, &tool)?;
                writeln!(stdout)?;
            } else {
                write_entry(&mut stdout, &tool)?;
                writeln!(stdout, "{}", safe_text(&tool.specification.description))?;
                writeln!(
                    stdout,
                    "\nInput schema\n{}",
                    review_text(&serde_json::to_string_pretty(&tool.specification.schema)?)
                )?;
                if let Some(schema) = tool.output_schema.as_deref() {
                    writeln!(
                        stdout,
                        "\nOutput schema\n{}",
                        review_text(&serde_json::to_string_pretty(schema)?)
                    )?;
                }
            }
        }
        Command::Check {
            name,
            arguments,
            json,
        } => {
            let arguments =
                serde_json::from_str(&arguments).context("parse tool arguments as JSON")?;
            let access = engine.check_tool_call(&name, &arguments)?;
            if json {
                serde_json::to_writer(&mut stdout, &access)?;
                writeln!(stdout)?;
            } else {
                writeln!(stdout, "{} · {:?}", safe_text(&name), access.permission)?;
                if let Some(blocked) = access.blocked {
                    writeln!(stdout, "{}", blocked.explanation())?;
                } else {
                    writeln!(
                        stdout,
                        "Catalog permission · {:?}",
                        access.catalog_permission
                    )?;
                }
                if let Some(path) = access.path_permission {
                    writeln!(stdout, "Workspace path · {path:?}")?;
                }
                for rule in access.rules {
                    let selected = rule
                        .matched_rule
                        .map_or_else(|| "default".into(), |number| format!("rule {number}"));
                    writeln!(
                        stdout,
                        "Policy layer {} · {selected} · {:?}",
                        rule.layer, rule.decision
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn write_entry(output: &mut impl Write, tool: &ToolInfo) -> Result<()> {
    writeln!(
        output,
        "{} · {}",
        safe_text(&tool.specification.name),
        tool.selection_label(),
    )?;
    Ok(())
}
