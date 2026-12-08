use std::pin::pin;

use alsvith_local::{
    config::LoadedConfig,
    engine::Options,
    store::Store,
    workspace::checkpoints::{CheckpointInfo, Checkpoints},
};
use anyhow::{Result, ensure};
use clap::Subcommand;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{review_text, safe_text};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Save the selected workspace's permitted files.
    Save {
        name: String,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List checkpoints belonging to the selected workspace.
    List {
        /// Limit the number of returned records.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Review or approve restoring a workspace checkpoint.
    Restore {
        id: Uuid,
        /// Include removal of additional eligible files in the preview.
        #[arg(long)]
        prune: bool,
        /// Apply the exact preview with its confirmation token.
        #[arg(long, value_name = "CONFIRMATION")]
        approve: Option<String>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect an interrupted workspace checkpoint restore.
    Pending {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// End a pending restore and keep its pre-write checkpoint.
    Abandon { operation: Uuid },
    /// Delete a checkpoint from the local store.
    Delete {
        id: Uuid,
        /// Confirm deletion of the saved checkpoint.
        #[arg(long)]
        yes: bool,
    },
}

pub(crate) async fn run(
    store: &Store,
    config: &LoadedConfig,
    options: &Options,
    command: Command,
) -> Result<()> {
    let checkpoints = Checkpoints::open(store, config, options)?;
    let cancel = CancellationToken::new();
    let mut operation = pin!(execute(checkpoints, command, cancel.clone()));
    tokio::select! {
        result = &mut operation => result,
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            cancel.cancel();
            operation.await
        }
    }
}

async fn execute(
    checkpoints: Checkpoints<'_>,
    command: Command,
    cancel: CancellationToken,
) -> Result<()> {
    match command {
        Command::Save { name, json } => {
            let saved = checkpoints.save(name, cancel).await?;
            if json {
                println!("{}", serde_json::to_string(&saved)?);
            } else {
                print_checkpoint(&saved);
            }
        }
        Command::List { limit, json } => {
            let entries = checkpoints.list(limit).await?;
            if json {
                println!("{}", serde_json::to_string(&entries)?);
            } else if entries.is_empty() {
                println!("No checkpoints in this workspace");
            } else {
                for entry in entries {
                    print_checkpoint(&entry);
                }
            }
        }
        Command::Restore {
            id,
            prune,
            approve,
            json,
        } => {
            let restore = checkpoints.prepare(id, prune, cancel.clone()).await?;
            if let Some(token) = approve {
                let receipt = restore.apply(&token, cancel).await?;
                if json {
                    println!("{}", serde_json::to_string(&receipt)?);
                } else {
                    println!(
                        "Restored checkpoint {} · {} paths changed",
                        receipt.checkpoint, receipt.changes
                    );
                    if let Some(preserved) = receipt.preserved {
                        println!("Pre-write versions saved in checkpoint {preserved}");
                    }
                }
            } else {
                let preview = restore.preview();
                if json {
                    println!("{}", serde_json::to_string(preview)?);
                } else {
                    println!(
                        "Restore {} · {} paths",
                        safe_text(&preview.checkpoint.name),
                        preview.changes.len()
                    );
                    if preview.checkpoint.git_head != preview.current_git_head {
                        println!(
                            "Checkpoint Git HEAD {} · current {}",
                            preview.checkpoint.git_head.as_deref().unwrap_or("none"),
                            preview.current_git_head.as_deref().unwrap_or("none")
                        );
                    }
                    if let Some(pending) = &preview.pending {
                        println!(
                            "Resume restore {} · preserved checkpoint {}",
                            pending.id, pending.inverse
                        );
                    }
                    println!("{}", review_text(&preview.diff));
                    for path in &preview.recovery_files {
                        println!(
                            "Retained recovery file {}",
                            safe_text(&path.to_string_lossy())
                        );
                    }
                    println!(
                        "Confirm this preview with --approve {}",
                        preview.confirmation
                    );
                }
            }
        }
        Command::Pending { json } => {
            let pending = checkpoints.pending().await?;
            if json {
                println!("{}", serde_json::to_string(&pending)?);
            } else if let Some(pending) = pending {
                println!(
                    "Pending restore {} · target {} · preserved checkpoint {}",
                    pending.id, pending.target, pending.inverse
                );
                println!(
                    "Open a fresh preview with alsvth checkpoints restore {}",
                    pending.target
                );
            } else {
                println!("No pending checkpoint restore");
            }
        }
        Command::Abandon { operation } => {
            let preserved = checkpoints.abandon(operation).await?;
            println!(
                "Ended restore {operation} · pre-write versions saved in checkpoint {preserved}"
            );
        }
        Command::Delete { id, yes } => {
            ensure!(yes, "pass --yes to delete checkpoint {id}");
            checkpoints.delete(id).await?;
        }
    }
    Ok(())
}

fn print_checkpoint(checkpoint: &CheckpointInfo) {
    println!(
        "{} · {} · {} paths · {} bytes · {}",
        checkpoint.id,
        safe_text(&checkpoint.name),
        checkpoint.paths,
        checkpoint.bytes,
        safe_text(&checkpoint.created_at)
    );
}
