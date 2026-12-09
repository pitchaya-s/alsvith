mod edits;
mod revisions;
mod transfer;

use std::{
    io::{self, Write},
    path::PathBuf,
};

use alsvith_core::{Event, EventBody, SpendingSummary};
use alsvith_local::{
    config::{ListScope, LoadedConfig},
    engine::Options,
    service::SessionService,
    session::{ArchiveView, SessionEdit, SessionOrganization, pictures_line},
    store::{SessionFilter, Store, WorkspaceFilter},
    workspace::{RestoreTarget, prepare_restore},
};
use alsvith_protocol::{Observation, Watch};
use anyhow::{Result, bail};
use clap::{Args, Subcommand};
use uuid::Uuid;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum SessionCommand {
    /// List saved conversations.
    List {
        #[command(flatten)]
        browse: Browse,
        /// Limit the number of returned records.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the conversation title, folder, tags and archive status.
    Details {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change the conversation title.
    Rename {
        id: Uuid,
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        title: Option<String>,
        /// Restore the automatic title.
        #[arg(long)]
        clear: bool,
    },
    /// Move a conversation to a virtual folder.
    Move {
        id: Uuid,
        #[arg(required_unless_present = "clear", conflicts_with = "clear")]
        folder: Option<String>,
        /// Return the conversation to the root.
        #[arg(long)]
        clear: bool,
    },
    /// Add tags to a conversation.
    Tag {
        id: Uuid,
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Remove tags from a conversation.
    Untag {
        id: Uuid,
        #[arg(required = true)]
        tags: Vec<String>,
    },
    /// Move a conversation out of active lists.
    Archive { id: Uuid },
    /// Return a conversation to active lists.
    Unarchive { id: Uuid },
    /// Create a branch from the latest settled turn or a selected boundary.
    Branch {
        id: Uuid,
        /// Include the turn with this RunFinished event sequence.
        #[arg(long)]
        through: Option<i64>,
        /// Stop just before the settled user message at this sequence.
        #[arg(long, conflicts_with = "through")]
        before: Option<i64>,
    },
    /// List settled user turns and their branch points.
    Turns {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List earlier views preserved within a conversation.
    History {
        id: Uuid,
        /// Limit the number of returned records.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview or select an earlier conversation view in place.
    Revise(revisions::Revise),
    /// List the conversation and its branch family.
    Tree {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the selected conversation history.
    Show { id: Uuid },
    /// Inspect the saved profile and manual choices for a session.
    Preset {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect model usage, outstanding reservations and estimated charges.
    Usage {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    Search {
        query: String,
        #[command(flatten)]
        browse: Browse,
        /// Include individual matching messages.
        #[arg(long)]
        messages: bool,
        /// Write the ranked results as a JSON array.
        #[arg(long)]
        json: bool,
    },
    /// Export committed events or a portable conversation bundle.
    Export {
        id: Uuid,
        #[command(flatten)]
        range: EventRange,
        /// Write at most this many events.
        #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
        limit: Option<u32>,
        /// Include settled conversation text, tool results and organization for import.
        #[arg(long, conflicts_with_all = ["after", "limit", "include_content"])]
        bundle: bool,
        /// Save the bundle to a new file instead of stdout.
        #[arg(short, long, requires = "bundle")]
        output: Option<PathBuf>,
    },
    /// Load a portable bundle into a new conversation using the selected settings.
    Import {
        /// JSON bundle file or '-' to read from stdin.
        file: PathBuf,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Replay and follow committed events as NDJSON.
    Watch {
        id: Uuid,
        #[command(flatten)]
        range: EventRange,
        /// Exit after emitting this run's terminal event.
        #[arg(long, value_name = "RUN_ID")]
        until_run: Option<Uuid>,
        /// Idle wait between checking for new commits.
        #[arg(long, default_value_t = 100, value_parser = clap::value_parser!(u64).range(25..=2000))]
        poll_ms: u64,
    },
    Delete {
        id: Uuid,
        /// Confirm deletion of the local conversation.
        #[arg(long)]
        yes: bool,
    },
    /// List effects whose outcome needs acknowledgement before resume.
    Pending {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Acknowledge an uncertain effect after inspecting its trace.
    Acknowledge { id: Uuid, effect: Uuid },
    /// List the saved workspace edits for a conversation.
    Edits {
        id: Uuid,
        /// Limit the number of returned records.
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u32).range(1..))]
        limit: u32,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview or approve restoring the files changed by one saved edit.
    Restore {
        id: Uuid,
        edit: Uuid,
        /// Apply the exact restore preview with its confirmation token.
        #[arg(long, value_name = "CONFIRMATION")]
        approve: Option<String>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview or approve undoing captured workspace edits from a saved turn onward.
    Rewind {
        id: Uuid,
        /// Sequence of a user turn shown by sessions turns.
        #[arg(long, value_name = "SEQUENCE", value_parser = clap::value_parser!(i64).range(1..))]
        before: i64,
        /// Rewind the conversation and captured workspace edits together.
        #[arg(long)]
        conversation: bool,
        /// Apply the exact rewind preview with its confirmation token.
        #[arg(long, value_name = "CONFIRMATION")]
        approve: Option<String>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Preview or approve reapplying the latest workspace rewind and its associated history view.
    Redo {
        id: Uuid,
        /// Apply the exact redo preview with its confirmation token.
        #[arg(long, value_name = "CONFIRMATION")]
        approve: Option<String>,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Args)]
pub(crate) struct Browse {
    /// Include sessions from every workspace.
    #[arg(long)]
    all: bool,
    /// Choose active, archived or all conversations.
    #[arg(long, default_value = "active")]
    archive: ArchiveView,
    /// Include the specified folder and its descendants.
    #[arg(long)]
    folder: Option<String>,
    /// Require this tag. Repeat to require several tags.
    #[arg(long = "tag")]
    tags: Vec<String>,
}

#[derive(Args)]
pub(crate) struct EventRange {
    /// Include transcript, tool results and previews in the NDJSON.
    #[arg(long)]
    pub(super) include_content: bool,
    /// Start after this committed event sequence.
    #[arg(long, default_value_t = 0, value_parser = clap::value_parser!(i64).range(0..))]
    pub(super) after: i64,
}

impl SessionCommand {
    fn session_filter(&self, config_path: PathBuf, options: &Options) -> Result<SessionFilter> {
        let browse = match self {
            Self::List { browse, .. } | Self::Search { browse, .. } => browse,
            _ => return Ok(WorkspaceFilter::Global.into()),
        };
        let workspace = if browse.all {
            WorkspaceFilter::Global
        } else {
            let config = LoadedConfig::load(config_path)?;
            let workspace = &config.settings.workspace;
            if workspace.list_scope == ListScope::Global {
                WorkspaceFilter::Global
            } else {
                let path = options.workspace.resolve(workspace)?;
                WorkspaceFilter::Workspace(
                    path.map(|path| {
                        path.into_os_string()
                            .into_string()
                            .map_err(|_| anyhow::anyhow!("workspace path is not UTF-8"))
                    })
                    .transpose()?,
                )
            }
        };
        SessionFilter::new(
            workspace,
            browse.archive,
            browse.folder.as_deref(),
            &browse.tags,
        )
    }
}

async fn organize(store: &Store, id: Uuid, edit: SessionEdit) -> Result<()> {
    let details = store.organize_session(id, None, edit).await?;
    show_organization(&details);
    Ok(())
}

fn show_organization(details: &SessionOrganization) {
    println!(
        "Title {}",
        safe_text(details.title.as_deref().unwrap_or("Automatic"))
    );
    println!(
        "Folder {}",
        safe_text(details.folder.as_deref().unwrap_or("Root"))
    );
    if !details.tags.is_empty() {
        let tags = details
            .tags
            .iter()
            .map(|tag| safe_text(tag))
            .collect::<Vec<_>>();
        println!("Tags {}", tags.join(", "));
    }
    match &details.archived_at {
        Some(time) => println!("Archived {}", safe_text(time)),
        None => println!("Active"),
    }
}

pub(crate) async fn session_command(
    store: Store,
    command: SessionCommand,
    config_path: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<u8> {
    let filter = command.session_filter(config_path.clone(), options)?;
    match command {
        SessionCommand::Branch {
            id,
            through,
            before,
        } => {
            let destination = Uuid::new_v4();
            if let Some(sequence) = before {
                store.fork_turn(id, destination, sequence).await?;
            } else {
                store.branch(id, destination, through).await?;
            }
            println!("{destination}");
        }
        SessionCommand::History { id, limit, json } => {
            revisions::list(&store, id, limit, json).await?
        }
        SessionCommand::Revise(args) => revisions::revise(&store, args).await?,
        SessionCommand::Turns { id, json } => {
            let points = store.fork_points(id).await?;
            if json {
                println!("{}", serde_json::to_string(&points)?);
            } else {
                for point in points {
                    println!(
                        "{} · {} · {}",
                        point.sequence,
                        safe_text(&point.outcome),
                        safe_text(&point.prompt)
                    );
                }
            }
        }
        SessionCommand::Tree { id, json } => {
            let nodes = store.session_tree(id).await?;
            if json {
                println!("{}", serde_json::to_string(&nodes)?);
            } else {
                for node in nodes {
                    println!(
                        "{}{} · {}",
                        "  ".repeat(node.depth),
                        node.id,
                        safe_text(
                            node.title
                                .as_deref()
                                .or(node.prompt.as_deref())
                                .unwrap_or("No new turns")
                        )
                    );
                }
            }
        }
        SessionCommand::List { limit, json, .. } => {
            let found = store.list_sessions(limit, filter, Vec::new()).await?;
            if json {
                println!("{}", serde_json::to_string(&found)?);
                return Ok(0);
            }
            for session in found {
                let folder = session
                    .organization
                    .folder
                    .as_deref()
                    .map(|folder| format!(" · {}", safe_text(folder)))
                    .unwrap_or_default();
                println!(
                    "{} · {} · {}{} · {}{}{}",
                    session.id,
                    session.last_event_at,
                    safe_text(&session.model),
                    session
                        .workspace
                        .map(|workspace| format!(" · {}", safe_text(&workspace)))
                        .unwrap_or_default(),
                    safe_text(&session.title),
                    folder,
                    if session.organization.archived() {
                        " · Archived"
                    } else {
                        ""
                    },
                );
            }
        }
        SessionCommand::Details { id, json } => {
            let details = store.session_details(id).await?;
            if json {
                println!("{}", serde_json::to_string(&details)?);
            } else {
                show_organization(&details.organization);
                if let Some(origin) = details.imported {
                    println!(
                        "Imported from {} · history through event {} · {}",
                        origin.source_session,
                        origin.through_sequence,
                        safe_text(&origin.imported_at)
                    );
                }
            }
        }
        SessionCommand::Rename { id, title, .. } => {
            organize(&store, id, SessionEdit::Rename(title)).await?;
        }
        SessionCommand::Move { id, folder, .. } => {
            organize(&store, id, SessionEdit::Move(folder)).await?;
        }
        SessionCommand::Tag { id, tags } => organize(&store, id, SessionEdit::Tag(tags)).await?,
        SessionCommand::Untag { id, tags } => {
            organize(&store, id, SessionEdit::Untag(tags)).await?
        }
        SessionCommand::Archive { id } => organize(&store, id, SessionEdit::Archive(true)).await?,
        SessionCommand::Unarchive { id } => {
            organize(&store, id, SessionEdit::Archive(false)).await?
        }
        SessionCommand::Search {
            query,
            messages,
            json,
            ..
        } => {
            let hits = if messages {
                store.search_messages_in(&query, filter).await?
            } else {
                store.search_in(&query, filter).await?
            };
            if json {
                println!("{}", serde_json::to_string(&hits)?);
            } else {
                for hit in hits {
                    println!(
                        "{} · {} · {}",
                        hit.session_id,
                        safe_text(&hit.title),
                        safe_text(&hit.excerpt)
                    );
                }
            }
        }
        SessionCommand::Show { id } => {
            store.visit_conversation_events(id, show_event).await?;
        }
        SessionCommand::Preset { id, json } => {
            let preset = store.session_preset(id).await?;
            if json {
                println!("{}", serde_json::to_string(&preset)?);
            } else if let Some(preset) = preset {
                println!("Profile {}", safe_text(&preset.profile));
                println!(
                    "Agent {}",
                    safe_text(preset.agent.as_deref().unwrap_or("from profile"))
                );
                println!(
                    "Policy {}",
                    safe_text(preset.policy.as_deref().unwrap_or("from configuration"))
                );
                println!(
                    "Effort {}",
                    preset
                        .effort
                        .map_or_else(|| "from configuration".into(), |level| level.to_string())
                );
                if !preset.disabled_tools.is_empty() {
                    println!(
                        "Disabled tools {}",
                        safe_text(
                            &preset
                                .disabled_tools
                                .into_iter()
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    );
                }
            } else {
                println!("No preset recorded for this session");
            }
        }
        SessionCommand::Usage { id, json } => show_usage(store.model_spending(id).await?, json)?,
        SessionCommand::Export {
            id,
            bundle: true,
            output,
            ..
        } => {
            transfer::export(&store, id, output).await?;
        }
        SessionCommand::Export {
            id, range, limit, ..
        } => {
            SessionService::new(store)
                .export(
                    id,
                    range.after,
                    limit,
                    range.include_content,
                    write_observation,
                )
                .await?;
        }
        SessionCommand::Import { file, json } => {
            transfer::import(store, config_path, options, ask_key, file, json).await?;
        }
        SessionCommand::Watch {
            id,
            range,
            until_run,
            poll_ms,
        } => {
            let sessions = SessionService::new(store);
            let follow = follow_events(
                &sessions,
                Watch {
                    session: id,
                    after: range.after,
                    until_run,
                    include_content: range.include_content,
                    poll_ms: Some(poll_ms),
                },
            );
            return tokio::select! {
                result = follow => result.map(|()| 0),
                interrupted = tokio::signal::ctrl_c() => {
                    interrupted?;
                    Ok(130)
                }
            };
        }
        SessionCommand::Delete { id, yes } => {
            if !yes {
                bail!("pass --yes to delete session {id} and its local search history");
            }
            store.delete(id).await?;
        }
        SessionCommand::Pending { id, json } => {
            let effects = store.pending_effects(id).await?;
            if json {
                println!("{}", serde_json::to_string(&effects)?);
            } else if effects.is_empty() {
                println!("No pending effects");
            } else {
                for effect in effects {
                    println!("{} · {}", effect.id, safe_text(&effect.description));
                }
            }
        }
        SessionCommand::Acknowledge { id, effect } => store.acknowledge(id, effect).await?,
        SessionCommand::Edits { id, limit, json } => edits::list(&store, id, limit, json).await?,
        SessionCommand::Restore {
            id,
            edit,
            approve,
            json,
        } => {
            let config = LoadedConfig::load(config_path)?;
            let restore =
                prepare_restore(&store, &config, options, id, RestoreTarget::Edit { edit }).await?;
            edits::restore(restore, approve, json).await?;
        }
        SessionCommand::Rewind {
            id,
            before,
            conversation,
            approve,
            json,
        } => {
            let config = LoadedConfig::load(config_path)?;
            let restore = prepare_restore(
                &store,
                &config,
                options,
                id,
                RestoreTarget::Before {
                    before,
                    conversation,
                },
            )
            .await?;
            edits::restore(restore, approve, json).await?;
        }
        SessionCommand::Redo { id, approve, json } => {
            let config = LoadedConfig::load(config_path)?;
            let restore = prepare_restore(
                &store,
                &config,
                options,
                id,
                RestoreTarget::Redo { redo: None },
            )
            .await?;
            edits::restore(restore, approve, json).await?;
        }
    }
    Ok(0)
}

fn show_usage(summary: SpendingSummary, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(&summary)?);
        return Ok(());
    }
    println!(
        "{} model requests · {} unsettled",
        summary.requests, summary.unsettled_requests
    );
    for (label, spend) in [
        ("Provider reported", summary.reported),
        ("Reserved after settlement", summary.reserved),
        ("Awaiting settlement", summary.unsettled),
    ] {
        if spend.total_tokens() > 0 {
            println!(
                "{label} · {} input · {} output tokens",
                spend.input_tokens, spend.output_tokens
            );
        }
    }
    if let Some(cost) = summary.total().cost_usd {
        println!("Estimated model charges ${cost}");
    }
    if summary.unpriced_requests > 0 {
        println!(
            "Pricing unavailable for {} requests",
            summary.unpriced_requests
        );
    }
    Ok(())
}

async fn follow_events(sessions: &SessionService, watch: Watch) -> Result<()> {
    let mut events = sessions.watch(watch).await?;
    while let Some(event) = events.next().await? {
        if let Err(error) = write_observation(event) {
            let kind = error
                .downcast_ref::<io::Error>()
                .map(io::Error::kind)
                .or_else(|| {
                    error
                        .downcast_ref::<serde_json::Error>()
                        .and_then(serde_json::Error::io_error_kind)
                });
            if kind == Some(io::ErrorKind::BrokenPipe) {
                return Ok(());
            }
            return Err(error);
        }
    }
    Ok(())
}

fn show_event(event: Event) -> Result<()> {
    let text = match event.body {
        EventBody::UserMessage { text, images } => match pictures_line(&text, images.len()) {
            Some(pictures) => format!("You ({pictures})\n{text}"),
            None => format!("You\n{text}"),
        },
        EventBody::ModelFinished { response, .. } => format!("Assistant\n{}", response.text),
        EventBody::UserSteering {
            text,
            check: Some(check),
            ..
        } => format!("Finish check {check}\n{text}"),
        EventBody::UserSteering { text, .. } => format!("Steering\n{text}"),
        EventBody::RunPaused => "Run paused".into(),
        EventBody::RunResumed => "Run resumed".into(),
        EventBody::RunRecovered { next_step, .. } => {
            format!("Run recovered at model step {next_step}")
        }
        EventBody::ToolStarted { id, name, plan, .. } => {
            format!("Action {id} {name} · {}", plan.target)
        }
        EventBody::ToolFinished { result, .. } => {
            format!("{} · {:?}\n{}", result.name, result.status, result.content)
        }
        EventBody::RunFinished {
            outcome, detail, ..
        } => {
            format!("{outcome} {}", detail.as_deref().unwrap_or(""))
        }
        EventBody::EffectAcknowledged { id, restored } => {
            if restored {
                format!("Workspace edit {id} restored")
            } else {
                format!("Effect {id} acknowledged")
            }
        }
        EventBody::ConversationRevised { view, preserved } => {
            format!("Selected conversation view {view} · saved previous view {preserved}")
        }
        EventBody::WorkspaceRewound {
            id,
            before,
            edits,
            changes,
            ..
        } => format!(
            "Workspace rewind {id} before turn {before} · {} saved edits · {changes} paths updated",
            edits.len()
        ),
        EventBody::WorkspaceRedone {
            id,
            before,
            edits,
            changes,
            ..
        } => format!(
            "Workspace redo {id} · rewind before turn {before} · {} saved edits · {changes} paths updated",
            edits.len()
        ),
        EventBody::WorkspaceRestorationsInherited { edits } => {
            format!(
                "Inherited {} workspace restorations from the source conversation",
                edits.len()
            )
        }
        EventBody::ContextCheckpoint { checkpoint } => format!(
            "Context summary through event {}\n{}",
            checkpoint.through_sequence, checkpoint.summary
        ),
        EventBody::ContextCompactionFailed { reason } => {
            format!("Context summary unavailable · {reason}")
        }
        _ => return Ok(()),
    };
    writeln!(io::stdout().lock(), "{}\n", safe_text(&text))?;
    Ok(())
}

fn write_observation(event: Observation) -> Result<()> {
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &event)?;
    writeln!(output)?;
    output.flush()?;
    Ok(())
}
