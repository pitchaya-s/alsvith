use std::path::Path;

use alsvith_local::{
    config::LoadedConfig,
    engine::WorkspaceSelection,
    workspace::{Worktree, WorktreeSession, Worktrees},
};
use anyhow::{Context, Result};
use clap::Subcommand;

use super::text::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Create a named checkout on a separate branch, or show it when it exists.
    Create {
        name: String,
        /// Start from a commit, branch, or tag. The default is the source checkout's HEAD.
        #[arg(long, value_name = "REVISION")]
        base: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// List the repository's named Alsvith worktrees.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Remove a clean worktree and keep its Git branch.
    Remove {
        name: String,
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn run(
    command: Command,
    config: &Path,
    data: &Path,
    source: &WorkspaceSelection,
) -> Result<()> {
    let repository = repository(config, data, source).await?;
    match command {
        Command::Create { name, base, json } => {
            print(&repository.create(&name, base.as_deref()).await?, json)?
        }
        Command::Remove { name, json } => {
            let removed = repository.remove(&name).await?;
            if json {
                print(&removed, true)?;
            } else {
                println!("Removed worktree {}", safe_text(&removed.name));
            }
        }
        Command::List { json } => {
            let entries = repository.list().await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&entries)?);
            } else if entries.is_empty() {
                println!("No named worktrees in this repository");
            } else {
                for entry in &entries {
                    print(entry, false)?;
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn session(
    name: &str,
    config: &Path,
    data: &Path,
    source: &WorkspaceSelection,
) -> Result<WorktreeSession> {
    repository(config, data, source).await?.session(name).await
}

async fn repository(config: &Path, data: &Path, source: &WorkspaceSelection) -> Result<Worktrees> {
    let config = LoadedConfig::load(config.to_owned())?;
    let source = source
        .resolve(&config.settings.workspace)?
        .context("select a Git workspace for named worktrees")?;
    Worktrees::open(&source, data).await
}

fn print(worktree: &Worktree, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string_pretty(worktree)?);
    } else {
        let branch = worktree
            .branch
            .as_deref()
            .or(worktree.head.as_deref())
            .unwrap_or("unavailable");
        let status = if worktree.prunable {
            " · missing"
        } else if worktree.locked {
            " · locked"
        } else {
            ""
        };
        println!(
            "{} · {} · {}{status}",
            safe_text(&worktree.name),
            safe_text(branch),
            safe_text(&worktree.path.display().to_string())
        );
    }
    Ok(())
}
