use std::pin::pin;

use alsvith_local::{
    store::Store,
    workspace::{EditRestore, RestoreTarget},
};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{review_text, safe_text};

pub(super) async fn list(store: &Store, session: Uuid, limit: u32, json: bool) -> Result<()> {
    let entries = store.saved_edits(session, limit).await?;
    if json {
        println!("{}", serde_json::to_string(&entries)?);
    } else if entries.is_empty() {
        println!("No saved edits");
    } else {
        for edit in entries {
            println!(
                "{} · {} · {} paths · {}",
                edit.id,
                edit.state.label(),
                edit.paths,
                safe_text(&edit.created_at)
            );
        }
    }
    Ok(())
}

pub(super) async fn restore(
    restore: EditRestore<'_>,
    approval: Option<String>,
    json: bool,
) -> Result<()> {
    let Some(approval) = approval else {
        let preview = restore.preview();
        if json {
            println!("{}", serde_json::to_string(preview)?);
        } else {
            let operation = match preview.target {
                RestoreTarget::Edit { edit } => format!("Restore {edit}"),
                RestoreTarget::Before { before, .. } => {
                    format!(
                        "Rewind before turn {before} · {} saved edits",
                        preview.edits.len()
                    )
                }
                RestoreTarget::Redo { redo: Some(id) } => format!("Redo workspace rewind {id}"),
                RestoreTarget::Redo { redo: None } => "Redo workspace rewind".into(),
            };
            println!(
                "{operation} · {} · {} paths to change",
                safe_text(&preview.workspace.to_string_lossy()),
                preview.changes
            );
            if let Some(id) = preview.pending {
                let action = if matches!(preview.target, RestoreTarget::Redo { .. }) {
                    "redo"
                } else {
                    "rewind"
                };
                println!("Resume pending {action} {id}");
            }
            if let Some(history) = &preview.conversation {
                println!("Conversation · {}", safe_text(&history.label));
                println!(
                    "{} turns set aside · {} turns brought back",
                    history.leaving, history.returning
                );
            }
            println!("{}", review_text(&preview.diff));
            if !preview.unchanged.is_empty() {
                println!(
                    "Already at saved contents · {} paths",
                    preview.unchanged.len()
                );
            }
            for file in &preview.recovery_files {
                println!(
                    "Retained recovery file {}",
                    safe_text(&file.to_string_lossy())
                );
            }
            println!(
                "Confirm this preview with --approve {}",
                preview.confirmation
            );
        }
        return Ok(());
    };
    let cancel = CancellationToken::new();
    let mut apply = pin!(restore.apply(&approval, cancel.clone()));
    let receipt = tokio::select! {
        result = &mut apply => result?,
        interrupted = tokio::signal::ctrl_c() => {
            interrupted?;
            cancel.cancel();
            apply.await?
        }
    };
    if json {
        println!("{}", serde_json::to_string(&receipt)?);
    } else if let Some(before) = receipt.before {
        let action = if receipt.redone {
            "Redid workspace rewind before turn"
        } else {
            "Rewound workspace before turn"
        };
        println!(
            "{action} {before} · {} saved edits · {} paths changed",
            receipt.edits.len(),
            receipt.changes,
        );
        if let Some(history) = receipt.conversation {
            println!("Selected conversation view {}", history.view);
            println!("Previous view saved as {}", history.preserved);
        }
        for file in receipt.recovery_files {
            println!(
                "Retained recovery file {}",
                safe_text(&file.to_string_lossy())
            );
        }
    } else {
        println!(
            "Restored edit {} · {} paths changed",
            receipt.id, receipt.changes
        );
    }
    Ok(())
}
