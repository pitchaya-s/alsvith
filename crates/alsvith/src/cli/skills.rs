use std::path::PathBuf;

use alsvith_core::Rule;
use alsvith_local::{
    config::{
        LoadedConfig,
        skills::{Library, duplicate_warnings},
    },
    engine::Options,
    workspace::configure_workspace,
};
use anyhow::{Result, ensure};
use clap::{Args, Subcommand};

use crate::{Delivery, load_for_delivery, review_text, safe_text};

use super::turn::one_turn;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Discover skills and show their sources and validation issues.
    List {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
        /// Include disabled skills.
        #[arg(long)]
        all: bool,
    },
    /// List skill groups and how many members are active under the selected profile.
    Groups {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect skills by name or inspect a single file or package by path.
    Show {
        selector: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install one local SKILL.md instruction file.
    Install { file: PathBuf },
    /// Remove matching instruction files and preserve package resources.
    Remove {
        selector: String,
        /// Confirm removal of the installed skill.
        #[arg(long)]
        yes: bool,
    },
    /// Use matching skills in one turn.
    Run(SkillRun),
}

#[derive(Args)]
pub(crate) struct SkillRun {
    selector: String,
    prompt: Option<String>,
    #[command(flatten)]
    pub(crate) delivery: Delivery,
}

pub(crate) async fn run(
    command: Command,
    config: PathBuf,
    data: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<u8> {
    match command {
        Command::List { json, all } => {
            let entries = discovered_library(config, options)?.list(all)?;
            emit_warnings(&duplicate_warnings(&entries));
            if json {
                println!("{}", serde_json::to_string(&entries)?);
            } else if entries.is_empty() {
                println!("No skills found. Select a workspace or install a skill from a file.");
            } else {
                for entry in entries {
                    println!(
                        "{} · {}{} · {}",
                        entry.name,
                        entry.origin.label(),
                        if entry.enabled { "" } else { " · Off" },
                        safe_text(entry.issue.as_deref().unwrap_or(&entry.description))
                    );
                }
            }
        }
        Command::Groups { json } => {
            let groups = discovered_library(config, options)?.catalog()?.groups;
            if json {
                println!("{}", serde_json::to_string(&groups)?);
            } else {
                for group in groups {
                    println!("@{} · {}", group.name, group.label());
                }
            }
        }
        Command::Show { selector, json } => {
            let matches = discovered_library(config, options)?.read(&selector)?;
            emit_warnings(&matches.warnings);
            if json {
                println!("{}", serde_json::to_string(&matches.documents)?);
            } else {
                for entry in matches.documents {
                    println!(
                        "{}\n{} · {}\n{}\n\n{}",
                        entry.summary.name,
                        entry.summary.origin.label(),
                        safe_text(&entry.summary.source.display().to_string()),
                        safe_text(
                            entry
                                .summary
                                .issue
                                .as_deref()
                                .unwrap_or(&entry.summary.description)
                        ),
                        review_text(&entry.body)
                    );
                }
            }
        }
        Command::Install { file } => {
            let path = config.canonicalize().unwrap_or_else(|_| config.clone());
            let library = Library::for_config(&path);
            let entry = library.install(&file)?;
            println!(
                "Installed {} · {}",
                entry.name,
                safe_text(&entry.source.display().to_string())
            );
        }
        Command::Remove { selector, yes } => {
            ensure!(yes, "pass --yes to remove matching skill instruction files");
            let removal = discovered_library(config, options)?.plan_removal(&selector)?;
            emit_warnings(&removal.warnings());
            let mut failures = 0;
            for (path, result) in removal.execute() {
                let path = safe_text(&path.display().to_string());
                match result {
                    Ok(()) => println!("Removed {path}"),
                    Err(error) => {
                        failures += 1;
                        eprintln!(
                            "Could not remove {path} · {}",
                            safe_text(&format!("{error:#}"))
                        );
                    }
                }
            }
            ensure!(failures == 0, "could not remove {failures} skill files");
        }
        Command::Run(run) => {
            let engine =
                load_for_delivery(config, data, options, ask_key, run.delivery.resume).await?;
            let command =
                engine.skill_invocation(&run.selector, run.prompt.as_deref().unwrap_or(""))?;
            emit_warnings(&command.warnings);
            return one_turn(engine, command.invocation, run.delivery).await;
        }
    }
    Ok(0)
}

fn discovered_library(config: PathBuf, options: &Options) -> Result<Library> {
    let loaded = LoadedConfig::load(config)?;
    let (_, profile) = loaded.profile(options.profile.as_deref())?;
    let (profile, _) = loaded
        .settings
        .resolve_agent(profile, options.agent.as_deref())?;
    let (_, policy) = loaded.policy(&profile, options.policy.as_deref())?;
    let workspace = options
        .workspace
        .resolve(&loaded.settings.workspace)?
        .as_deref()
        .map(|path| {
            let (mut workspace, _, _) = configure_workspace(
                path,
                &loaded.settings.workspace.exclude,
                options.trust_project,
            )?;
            workspace.set_permissions(&policy.workspace_paths)?;
            Ok::<_, anyhow::Error>(workspace)
        })
        .transpose()?;
    Ok(loaded.skills(
        loaded.settings.extensions(&profile)?.skills,
        workspace,
        policy.workspace_read != Rule::Deny,
        options.skill_overrides.clone(),
    ))
}

pub(crate) fn emit_warnings(warnings: &[String]) {
    for warning in warnings {
        eprintln!("Warning · {}", safe_text(warning));
    }
}
