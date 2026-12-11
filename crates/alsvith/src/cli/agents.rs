use std::{
    io::{self, Write},
    path::PathBuf,
};

use alsvith_local::{
    engine::{Invocation, Options},
    service::SessionService,
    store::Store,
};
use alsvith_protocol::SessionActivity;
use anyhow::Result;
use clap::{Args, Subcommand};
use uuid::Uuid;

use crate::{Delivery, RunOutput, load, safe_text};

use super::turn::{one_turn, validate_output};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Run a scoped child with an explicit task, or continue one of its sessions.
    Delegate(Delegate),
    /// List child sessions created from a parent.
    List {
        parent: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show a conversation's current work, child tasks and pending reviews.
    Activity {
        parent: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read the committed answer to a child's initial task.
    Result {
        parent: Uuid,
        child: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
pub(crate) struct Delegate {
    parent: Uuid,
    #[arg(value_name = "PROFILE")]
    child_profile: String,
    prompt: String,
    /// Continue the specified child conversation.
    #[arg(long)]
    resume: Option<Uuid>,
    /// Reuse this request ID to avoid admitting the same delegation twice.
    #[arg(long)]
    request_id: Option<Uuid>,
    /// Include an explicitly selected file from the child's workspace.
    #[arg(long, value_name = "PATH")]
    attach: Vec<PathBuf>,
    #[command(flatten)]
    output: RunOutput,
}

pub(crate) async fn run(
    command: Command,
    config: PathBuf,
    data: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<u8> {
    match command {
        Command::Delegate(delegate) => {
            validate_output(delegate.output)?;
            let parent = load(config, data, options, ask_key).await?;
            let request = delegate.request_id.unwrap_or_else(Uuid::new_v4);
            let agent = parent
                .delegate_session(
                    delegate.parent,
                    &delegate.child_profile,
                    request,
                    delegate.resume,
                )
                .await?;
            one_turn(
                agent,
                Invocation {
                    prompt: delegate.prompt,
                    ..Invocation::default()
                },
                Delivery {
                    output: delegate.output,
                    resume: delegate.resume,
                    continue_latest: false,
                    request_id: Some(request),
                    enqueue: false,
                    background: false,
                    attach: delegate.attach,
                    picture: Vec::new(),
                },
            )
            .await
        }
        Command::List { parent, json } => {
            let sessions = Store::open(&data)?.child_sessions(parent).await?;
            let mut out = io::stdout().lock();
            if json {
                writeln!(out, "{}", serde_json::to_string(&sessions)?)?;
            } else {
                if sessions.is_empty() {
                    writeln!(out, "No child sessions for this parent.")?;
                }
                for session in sessions {
                    write!(
                        out,
                        "{} · {} · {}",
                        session.session_id,
                        safe_text(&session.profile),
                        session.status.as_str(),
                    )?;
                    if let Some(checkout) = session.worktree {
                        write!(
                            out,
                            " · {} · {}",
                            checkout.name,
                            safe_text(&checkout.path.display().to_string())
                        )?;
                    }
                    writeln!(out)?;
                }
            }
            Ok(0)
        }
        Command::Activity { parent, json } => {
            let activity = SessionService::new(Store::open(&data)?)
                .activity(parent)
                .await?;
            print_activity(&activity, json)?;
            Ok(0)
        }
        Command::Result {
            parent,
            child,
            json,
        } => {
            let result = Store::open(&data)?.child_result(parent, child).await?;
            let mut out = io::stdout().lock();
            if json {
                writeln!(out, "{}", serde_json::to_string(&result)?)?;
            } else {
                writeln!(out, "{}", safe_text(&result.text))?;
            }
            Ok(0)
        }
    }
}

pub(super) fn print_activity(activity: &SessionActivity, json: bool) -> Result<()> {
    let mut out = io::stdout().lock();
    if json {
        writeln!(out, "{}", serde_json::to_string(activity)?)?;
        return Ok(());
    }
    if activity.parent.is_none() && activity.children.is_empty() {
        writeln!(out, "No tasks for this conversation.")?;
    }
    for task in activity.parent.iter().chain(&activity.children) {
        let receipt = &task.receipt;
        let line = task.prompt.lines().next().unwrap_or("Task");
        writeln!(
            out,
            "{} · {} · {} · {}",
            receipt.request_id,
            safe_text(&receipt.profile),
            receipt.status.as_str(),
            safe_text(line)
        )?;
    }
    for review in &activity.reviews {
        writeln!(
            out,
            "Review {} · {} · {}",
            review.target.id,
            review.target.task.session_id,
            safe_text(&review.tool)
        )?;
    }
    Ok(())
}
