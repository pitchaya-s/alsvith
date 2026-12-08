use alsvith_local::store::{ConversationTarget, Store};
use anyhow::{Result, anyhow};
use clap::Args;
use uuid::Uuid;

use crate::safe_text;

#[derive(Args)]
pub(crate) struct Revise {
    session: Uuid,
    /// Rewind to just before this settled user message.
    #[arg(long, required_unless_present = "view", conflicts_with = "view")]
    before: Option<i64>,
    /// Select an earlier conversation view from sessions history.
    #[arg(long)]
    view: Option<Uuid>,
    /// Apply the exact preview.
    #[arg(long, value_name = "CONFIRMATION")]
    approve: Option<String>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

pub(super) async fn list(store: &Store, session: Uuid, limit: u32, json: bool) -> Result<()> {
    let saved = store.conversation_views(session, limit).await?;
    if json {
        println!("{}", serde_json::to_string(&saved)?);
    } else if saved.is_empty() {
        println!("No earlier conversation views");
    } else {
        for view in saved {
            println!(
                "{}  {}  {}",
                view.id,
                view.created_at,
                safe_text(&view.label)
            );
        }
    }
    Ok(())
}

pub(super) async fn revise(store: &Store, args: Revise) -> Result<()> {
    let target = match (args.before, args.view) {
        (Some(sequence), None) => ConversationTarget::Before { sequence },
        (None, Some(view)) => ConversationTarget::Saved { view },
        _ => return Err(anyhow!("select a turn or a saved conversation view")),
    };
    if let Some(confirmation) = args.approve {
        let receipt = store
            .revise_conversation(args.session, target, confirmation)
            .await?;
        if args.json {
            println!("{}", serde_json::to_string(&receipt)?);
        } else {
            println!("Selected conversation view {}", receipt.view);
            println!("Previous view saved as {}", receipt.preserved);
        }
        return Ok(());
    }
    let preview = store.preview_conversation(args.session, target).await?;
    if args.json {
        println!("{}", serde_json::to_string(&preview)?);
    } else {
        println!("{} · Conversation", safe_text(&preview.label));
        println!(
            "{} turns set aside · {} turns brought back",
            preview.leaving, preview.returning
        );
        if let Some(prompt) = preview.last_prompt {
            println!(
                "Last turn in the selected view · {}",
                safe_text(&prompt.prompt)
            );
        }
        println!(
            "Confirm this preview with --approve {}",
            preview.confirmation
        );
    }
    Ok(())
}
