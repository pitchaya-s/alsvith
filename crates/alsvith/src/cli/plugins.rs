use std::path::PathBuf;

use alsvith_local::{
    config::{LoadedConfig, Plugin},
    plugins::{self, Source, Update},
};
use anyhow::{Result, ensure};
use clap::Subcommand;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List plugins and the agents, commands, servers and skills each one adds.
    List {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Install a plugin from a directory or a Git repository.
    Add {
        /// A plugin directory, or a Git URL such as https://example.com/team/kit.git.
        source: String,
        /// Install under this name instead of the directory or repository name.
        #[arg(long)]
        name: Option<String>,
        /// Check out this branch or tag of a Git repository.
        #[arg(long = "ref", value_name = "BRANCH_OR_TAG")]
        reference: Option<String>,
    },
    /// Fetch the newest commit of installed plugins that came from Git.
    Update {
        /// Update only this plugin.
        name: Option<String>,
    },
    /// Delete an installed plugin.
    Remove {
        name: String,
        /// Confirm the removal.
        #[arg(long)]
        yes: bool,
    },
}

pub(crate) fn run(command: Command, config: PathBuf) -> Result<()> {
    match command {
        Command::List { json } => {
            let plugins = LoadedConfig::load(config)?.plugins;
            if json {
                println!("{}", serde_json::to_string(&plugins)?);
            } else if plugins.is_empty() {
                println!("No plugins found. Add one with alsvth plugins add SOURCE.");
            } else {
                for plugin in &plugins {
                    print_plugin(plugin);
                }
            }
        }
        Command::Add {
            source,
            name,
            reference,
        } => {
            let source = Source::parse(&source, reference.as_deref())?;
            let plugin = plugins::install(&config, &source, name.as_deref())?;
            print!("Installed ");
            print_plugin(&plugin);
            println!("Its settings apply from the next session. Use /reload in an open terminal.");
        }
        Command::Update { name } => {
            let names = match name {
                Some(name) => vec![name],
                None => LoadedConfig::load(config.clone())?
                    .plugins
                    .into_iter()
                    .filter(|plugin| plugin.installed)
                    .map(|plugin| plugin.name)
                    .collect(),
            };
            if names.is_empty() {
                println!("No installed plugins.");
            }
            for name in names {
                match plugins::update(&config, &name)? {
                    Update::Current => println!("{name} · already current"),
                    Update::Updated { from, to } => {
                        println!("{name} · updated {} to {}", short(&from), short(&to));
                    }
                    Update::NotFromGit => println!("{name} · not from Git, left as it is"),
                }
            }
        }
        Command::Remove { name, yes } => {
            ensure!(yes, "pass --yes to remove the plugin {name}");
            let root = plugins::remove(&config, &name)?;
            println!(
                "Removed {name} · {}",
                safe_text(&root.display().to_string())
            );
        }
    }
    Ok(())
}

fn print_plugin(plugin: &Plugin) {
    let mut line = vec![plugin.name.clone()];
    if let Some(version) = &plugin.version {
        line.push(version.clone());
    }
    if !plugin.enabled {
        line.push("Off".into());
    }
    if !plugin.installed {
        line.push(safe_text(&plugin.root.display().to_string()));
    }
    if !plugin.description.is_empty() {
        line.push(safe_text(&plugin.description));
    }
    println!("{}", line.join(" · "));
    let mut adds = plugin.provides.clone();
    if plugin.skills {
        adds.push("skills".into());
    }
    if !adds.is_empty() {
        println!("  Adds {}", adds.join(", "));
    }
}

fn short(commit: &str) -> &str {
    commit.get(..12).unwrap_or(commit)
}
