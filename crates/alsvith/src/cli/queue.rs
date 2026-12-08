use std::io::{self, Write};

use alsvith_local::session::{Scheduling, TurnReceipt};
use alsvith_local::store::Store;
use anyhow::{Result, bail};
use clap::Subcommand;
use serde::Serialize;
use uuid::Uuid;

use crate::{RunOutput, safe_text};

#[derive(Subcommand)]
pub(crate) enum QueueCommand {
    /// List pending and recent requests for a session.
    List {
        session: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect a request by its stable ID.
    Show {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the approval rules committed when a request was admitted.
    Policy {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the tool identities committed when a request was admitted.
    Tools {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Withdraw a queued request or signal an active execution to cancel.
    Cancel {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Hold an active request at its next execution boundary.
    Pause {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resume a held request while its execution owner is running.
    Resume {
        request: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Continue an interrupted request from its committed checkpoint.
    Recover {
        request: Uuid,
        #[command(flatten)]
        output: RunOutput,
    },
    /// Run the oldest pending request with the selected connection and profile.
    Run {
        session: Uuid,
        #[command(flatten)]
        output: RunOutput,
    },
    /// Execute opted-in background requests in the selected workspace.
    Serve {
        /// Open a private Unix control socket inside the data directory.
        #[arg(long)]
        listen: bool,
        /// Also serve a profile with its configured provider and policy. Repeat for each worker.
        #[arg(long, value_name = "PROFILE")]
        worker: Vec<String>,
    },
}

pub(crate) async fn inspect_queue(store: Store, command: QueueCommand) -> Result<()> {
    match command {
        QueueCommand::List { session, json } => {
            let requests = store.requests(session).await?;
            if json {
                writeln!(io::stdout().lock(), "{}", serde_json::to_string(&requests)?)?;
            } else {
                for receipt in requests {
                    print_receipt(&receipt, false)?;
                }
            }
        }
        QueueCommand::Show { request, json } => {
            print_receipt(&store.request(request).await?, json)?
        }
        QueueCommand::Policy { request, json } => {
            print_snapshot(
                store.request_approval_policy(request).await?,
                "approval",
                json,
            )?;
        }
        QueueCommand::Tools { request, json } => {
            print_snapshot(store.request_tool_admission(request).await?, "tool", json)?;
        }
        QueueCommand::Cancel { request, json } => {
            print_receipt(&store.cancel_request(request).await?, json)?;
        }
        QueueCommand::Pause { request, json } => {
            print_receipt(&store.set_request_paused(request, true).await?, json)?;
        }
        QueueCommand::Resume { request, json } => {
            print_receipt(&store.set_request_paused(request, false).await?, json)?;
        }
        QueueCommand::Run { .. } | QueueCommand::Recover { .. } | QueueCommand::Serve { .. } => {
            bail!("running queued requests requires a model connection")
        }
    }
    Ok(())
}

fn print_snapshot<T: Serialize>(snapshot: Option<T>, kind: &str, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(&snapshot)?);
    } else if let Some(snapshot) = snapshot {
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
    } else {
        println!("No {kind} snapshot recorded for this request");
    }
    Ok(())
}

pub(super) fn print_receipt(receipt: &TurnReceipt, json: bool) -> Result<()> {
    if json {
        writeln!(io::stdout().lock(), "{}", serde_json::to_string(receipt)?)?;
    } else {
        let status = receipt.status_label();
        let scheduling = if receipt.scheduling == Scheduling::Background {
            " · background"
        } else {
            ""
        };
        writeln!(
            io::stdout().lock(),
            "{} · {status}{scheduling} · session {} · {}",
            receipt.request_id,
            receipt.session_id,
            safe_text(&receipt.prompt_preview)
        )?;
        if let Some(detail) = &receipt.detail {
            eprintln!("{}", safe_text(detail));
        }
    }
    Ok(())
}
