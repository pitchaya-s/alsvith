use std::io::{self, Write};

use alsvith_local::service::SessionService;
use alsvith_protocol::{Command as Request, PlanSummary, Reply};
use anyhow::Result;
use clap::Subcommand;
use uuid::Uuid;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List drafts and their execution state in a conversation.
    List {
        session: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the saved draft before revising or approving it.
    Show {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Close an unapplied draft and keep its history.
    Discard {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

pub(crate) enum Access<'a> {
    Local(&'a SessionService),
    #[cfg(unix)]
    Socket(&'a std::path::Path),
}

pub(crate) async fn run(access: Access<'_>, command: Command) -> Result<()> {
    let (request, json) = match command {
        Command::List { session, json } => (Request::ListPlans { session }, json),
        Command::Show { id, json } => (Request::ShowPlan { id }, json),
        Command::Discard { id, json } => (Request::DiscardPlan { id }, json),
    };
    let reply = match access {
        #[cfg(unix)]
        Access::Socket(path) => super::client::transport::one_reply(path, request).await?,
        Access::Local(service) => match request {
            Request::ListPlans { session } => Reply::Plans(service.list_plans(session).await?),
            Request::ShowPlan { id } => Reply::Plan(service.plan(id).await?),
            Request::DiscardPlan { id } => Reply::Plan(service.discard_plan(id).await?),
            _ => unreachable!("plans command only constructs plan requests"),
        },
    };
    let mut out = io::stdout().lock();
    match reply {
        Reply::Plans(plans) if json => writeln!(out, "{}", serde_json::to_string(&plans)?)?,
        Reply::Plans(plans) => {
            if plans.is_empty() {
                writeln!(out, "No plans in this conversation.")?;
            }
            for plan in plans {
                write_summary(&mut out, &plan)?;
            }
        }
        Reply::Plan(draft) if json => writeln!(out, "{}", serde_json::to_string(&draft)?)?,
        Reply::Plan(draft) => {
            write_summary(&mut out, &draft.summary)?;
            if let Some(id) = draft.summary.previous {
                writeln!(out, "Revises {id}")?;
            }
            if let Some(id) = draft.summary.execution {
                writeln!(out, "Execution request {id}")?;
            }
            if let Some(body) = draft.markdown {
                writeln!(out, "\n{}", safe_text(&body))?;
            }
        }
        _ => anyhow::bail!("expected a plan reply"),
    }
    Ok(())
}

fn write_summary(out: &mut impl Write, entry: &PlanSummary) -> Result<()> {
    writeln!(
        out,
        "{} · {} · {}",
        entry.target.request_id,
        entry.phase.label(),
        safe_text(&entry.title)
    )?;
    Ok(())
}
