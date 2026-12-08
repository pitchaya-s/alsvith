use std::io::{self, Write};

use alsvith_local::service::SessionService;
use alsvith_protocol::{
    ApprovalGrant, Command as Request, GrantScope, RememberApproval, Reply, Review,
};
use anyhow::{Result, bail};
use clap::Subcommand;
use uuid::Uuid;

use crate::{review_text, safe_text};

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List pending reviews in a conversation.
    List {
        session: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the exact proposal and its approval options.
    Show {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Approve the action, optionally remembering it for a limited time.
    Approve {
        id: Uuid,
        /// Reuse this approval for the specified number of seconds, within policy limits.
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u32).range(1..))]
        remember: Option<u32>,
        /// Limit reuse to the originating request, including its recovery.
        #[arg(long, requires = "remember")]
        request_only: bool,
    },
    /// Decline this review.
    Decline { id: Uuid },
    /// Inspect reusable approvals and their state in a conversation.
    Grants {
        session: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Revoke a reusable approval for future actions.
    Revoke {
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

impl Access<'_> {
    async fn send(&self, request: Request) -> Result<Reply> {
        let service = match self {
            Self::Local(service) => service,
            #[cfg(unix)]
            Self::Socket(path) => return super::client::transport::one_reply(path, request).await,
        };
        Ok(match request {
            Request::ListReviews { session } => {
                Reply::Reviews(service.list_reviews(session).await?)
            }
            Request::ShowReview { id } => Reply::Review(service.review(id).await?),
            Request::DecideReview {
                id,
                approved,
                remember,
            } => Reply::Review(service.decide_review(id, approved, remember).await?),
            Request::ListApprovalGrants { session } => {
                Reply::ApprovalGrants(service.approval_grants(session).await?)
            }
            Request::RevokeApprovalGrant { id } => {
                Reply::ApprovalGrant(service.revoke_approval_grant(id).await?)
            }
            _ => bail!("unsupported review request"),
        })
    }
}

pub(crate) async fn run(access: Access<'_>, command: Command) -> Result<()> {
    let (request, json, confirmation) = match command {
        Command::List { session, json } => (Request::ListReviews { session }, json, None),
        Command::Show { id, json } => (Request::ShowReview { id }, json, None),
        Command::Approve {
            id,
            remember,
            request_only,
        } => {
            let remember = remember.map(|seconds| RememberApproval {
                seconds,
                scope: if request_only {
                    GrantScope::Request
                } else {
                    GrantScope::Session
                },
            });
            let confirmation = if remember.is_some() {
                "Approval remembered"
            } else {
                "Approval recorded"
            };
            (
                Request::DecideReview {
                    id,
                    approved: true,
                    remember,
                },
                false,
                Some(confirmation),
            )
        }
        Command::Decline { id } => (
            Request::DecideReview {
                id,
                approved: false,
                remember: None,
            },
            false,
            Some("Decline recorded"),
        ),
        Command::Grants { session, json } => (Request::ListApprovalGrants { session }, json, None),
        Command::Revoke { id, json } => (Request::RevokeApprovalGrant { id }, json, None),
    };
    let reply = access.send(request).await?;
    let mut out = io::stdout().lock();
    match reply {
        Reply::Reviews(entries) if json => writeln!(out, "{}", serde_json::to_string(&entries)?)?,
        Reply::Reviews(entries) => {
            if entries.is_empty() {
                writeln!(out, "No reviews are waiting for this session.")?;
            }
            for entry in &entries {
                write_summary(&mut out, entry)?;
            }
        }
        Reply::Review(entry) if json => writeln!(out, "{}", serde_json::to_string(&entry)?)?,
        Reply::Review(entry) => {
            if let Some(confirmation) = confirmation {
                writeln!(out, "{confirmation} · {}", entry.review.id)?;
            } else {
                write_summary(&mut out, &entry)?;
                writeln!(out, "{}", review_text(&entry.review.plan.preview))?;
                if let Some(offer) = entry.review.remember {
                    writeln!(
                        out,
                        "\nReusable approval · {} · up to {} seconds",
                        safe_text(&offer.summary),
                        offer.max_seconds
                    )?;
                }
            }
        }
        Reply::ApprovalGrants(entries) if json => {
            writeln!(out, "{}", serde_json::to_string(&entries)?)?
        }
        Reply::ApprovalGrants(entries) => {
            if entries.is_empty() {
                writeln!(out, "No saved approvals for this conversation.")?;
            }
            for entry in &entries {
                write_grant(&mut out, entry)?;
            }
        }
        Reply::ApprovalGrant(entry) if json => writeln!(out, "{}", serde_json::to_string(&entry)?)?,
        Reply::ApprovalGrant(entry) => write_grant(&mut out, &entry)?,
        _ => bail!("unexpected review reply"),
    }
    Ok(())
}

fn write_summary(output: &mut impl Write, entry: &Review) -> Result<()> {
    let proposal = &entry.review;
    let state = match entry.approved {
        Some(true) => "approved",
        Some(false) => "declined",
        None => "waiting",
    };
    writeln!(
        output,
        "{} · {} · {:?} · {} · {state}",
        proposal.id,
        safe_text(&proposal.tool),
        proposal.plan.effect,
        safe_text(&proposal.plan.target)
    )?;
    Ok(())
}

fn write_grant(output: &mut impl Write, entry: &ApprovalGrant) -> Result<()> {
    writeln!(
        output,
        "{} · {} · {} · {} · {}s left · {} uses · {}",
        entry.id,
        entry.state.label(),
        entry.scope.label(),
        safe_text(&entry.profile),
        entry.seconds_left(),
        entry.uses,
        safe_text(&entry.summary)
    )?;
    Ok(())
}
