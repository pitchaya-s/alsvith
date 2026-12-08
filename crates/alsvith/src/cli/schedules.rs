use std::{path::PathBuf, sync::Arc};

use alsvith_local::{
    automation::AutomationEvent,
    config::{
        LoadedConfig,
        schedule::{Trigger, display_time},
    },
    engine::Options,
    store::{
        Store,
        schedules::{SavedSchedule, ScheduleControl, ScheduleInfo},
    },
};
use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use serde::Serialize;
use uuid::Uuid;

use crate::{load_engine, safe_text};

#[derive(Subcommand)]
pub(crate) enum ScheduleCommand {
    /// List schedule definitions from Lua.
    Templates {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Save a schedule and its resolved workflow under the selected workers.
    Install {
        name: String,
        /// Save the schedule in a paused state until you resume it.
        #[arg(long)]
        paused: bool,
        /// Replace a saved schedule and preserve its separate history.
        #[arg(long)]
        replace: bool,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List saved schedules.
    List(Page),
    /// Inspect an installed trigger and its next launch.
    Show(Selection),
    /// Inspect recent launches, missed occurrences and controls.
    History {
        id: Uuid,
        #[command(flatten)]
        page: Page,
    },
    /// Inspect committed events awaiting this schedule.
    Pending {
        id: Uuid,
        #[command(flatten)]
        page: Page,
    },
    /// Hold future launches from this schedule.
    Pause(Selection),
    /// Resume a paused or blocked schedule.
    Resume(Selection),
    /// Cancel future launches and retain history.
    Cancel(Selection),
}

#[derive(Args)]
pub(crate) struct Page {
    /// Limit the number of returned records.
    #[arg(long, default_value = "50", value_parser = clap::value_parser!(u16).range(1..=1000))]
    limit: u16,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(crate) struct Selection {
    id: Uuid,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

pub(crate) async fn run(
    command: ScheduleCommand,
    config_file: PathBuf,
    data_dir: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<()> {
    match command {
        ScheduleCommand::Templates { json } => {
            let config = LoadedConfig::load(config_file)?;
            let schedules = &config.settings.schedules;
            if json {
                return print_json(schedules);
            }
            if schedules.is_empty() {
                println!("No schedules configured.");
            }
            for (name, schedule) in schedules {
                println!(
                    "{name} · {} · {}",
                    schedule.workflow,
                    trigger(&schedule.trigger)
                );
            }
        }
        ScheduleCommand::Install {
            name,
            paused,
            replace,
            json,
        } => {
            let config = Arc::new(LoadedConfig::load(config_file)?);
            let engine = load_engine(config, data_dir, options, ask_key).await?;
            let schedule = engine
                .install_schedule(options, name, paused, replace)
                .await?;
            show(&schedule, json)?;
        }
        command => inspect(Store::open(&data_dir)?, command).await?,
    }
    Ok(())
}

async fn inspect(store: Store, command: ScheduleCommand) -> Result<()> {
    match command {
        ScheduleCommand::List(page) => {
            let schedules = store.schedules(page.limit).await?;
            if page.json {
                return print_json(&schedules);
            }
            if schedules.is_empty() {
                println!("No schedules installed.");
            }
            for schedule in schedules {
                line(&schedule);
            }
        }
        ScheduleCommand::Show(selection) => {
            show(&store.schedule(selection.id).await?, selection.json)?;
        }
        ScheduleCommand::History { id, page } => {
            let history = store.schedule_history(id, page.limit).await?;
            if page.json {
                return print_json(&history);
            }
            for event in history {
                println!(
                    "{} · {} · {}",
                    event.recorded_at,
                    safe_text(&event.kind),
                    safe_text(&event.detail)
                );
                if let Some(due) = event.due_ms {
                    println!("  Due {}", display_time(due));
                }
                if let Some(time) = event.coalesced_since_ms {
                    println!(
                        "  Coalesced earlier occurrences from {}",
                        display_time(time)
                    );
                }
                if let Some(file) = event.file {
                    println!(
                        "  File {} · {} · first seen {}",
                        safe_text(&file.path.display().to_string()),
                        file.change.as_str(),
                        display_time(file.first_seen_ms)
                    );
                    if let Some(before) = file.previous_sha256 {
                        println!("  Previous SHA-256 {}", safe_text(&before));
                    }
                    if let Some(after) = file.sha256 {
                        println!("  Current SHA-256 {}", safe_text(&after));
                    }
                }
                if let Some(source) = &event.event {
                    print_event(source, "  ");
                }
                if let Some(run) = event.workflow_run_id {
                    println!("  Workflow {run} · alsvth workflows show {run}");
                }
            }
        }
        ScheduleCommand::Pending { id, page } => {
            let events = store.pending_schedule_events(id, page.limit).await?;
            if page.json {
                return print_json(&events);
            }
            if events.is_empty() {
                println!("No pending events.");
            }
            for event in &events {
                print_event(event, "");
            }
        }
        ScheduleCommand::Pause(selection) => {
            control(&store, selection, ScheduleControl::Pause).await?
        }
        ScheduleCommand::Resume(selection) => {
            control(&store, selection, ScheduleControl::Resume).await?
        }
        ScheduleCommand::Cancel(selection) => {
            control(&store, selection, ScheduleControl::Cancel).await?
        }
        ScheduleCommand::Templates { .. } | ScheduleCommand::Install { .. } => {
            anyhow::bail!("this command requires a loaded configuration");
        }
    }
    Ok(())
}

async fn control(store: &Store, selection: Selection, control: ScheduleControl) -> Result<()> {
    show(
        &store.control_schedule(selection.id, control).await?,
        selection.json,
    )
}

fn line(schedule: &ScheduleInfo) {
    println!(
        "{} · {} · {} · {}",
        schedule.id,
        safe_text(&schedule.name),
        schedule.state.as_str(),
        schedule.next_due_ms.map(display_time).unwrap_or_else(|| {
            if schedule.event_driven {
                "event trigger".into()
            } else {
                "no next occurrence".into()
            }
        })
    );
}

fn show(schedule: &SavedSchedule, json: bool) -> Result<()> {
    if json {
        return print_json(schedule);
    }
    let info = &schedule.info;
    line(info);
    println!(
        "Workflow {} · worker {} · {}",
        safe_text(&info.workflow),
        safe_text(&info.profile),
        trigger(&schedule.definition.trigger)
    );
    if let Some(workspace) = &info.workspace {
        println!("Workspace {}", safe_text(workspace));
    }
    if let Some(file) = &schedule.file_monitor {
        if let Some(digest) = &file.baseline_sha256 {
            println!("Baseline SHA-256 {}", safe_text(digest));
        } else {
            println!("Baseline file is absent");
        }
        if let Some(pending) = &file.pending {
            println!("Change first seen {}", display_time(pending.first_seen_ms));
        }
    }
    if let Some(cursor) = schedule.event_cursor {
        println!("Event cursor {cursor}");
    }
    println!("{} launches · {}", info.launches, safe_text(&info.detail));
    Ok(())
}

fn trigger(trigger: &Trigger) -> String {
    match trigger {
        Trigger::Once { at } => format!("once at {}", safe_text(at)),
        Trigger::Interval { seconds, .. } => format!("every {seconds} seconds"),
        Trigger::Cron {
            expression,
            timezone,
        } => format!("{} · {}", safe_text(expression), safe_text(timezone)),
        Trigger::FileChange(file) => format!(
            "watch {} · poll every {}s",
            safe_text(&file.path.display().to_string()),
            file.poll_seconds
        ),
        Trigger::Event(trigger) => {
            let event = trigger.event.as_str();
            match trigger.session {
                Some(session) => format!("on {event} · session {session}"),
                None => format!("on {event}"),
            }
        }
    }
}

fn print_event(event: &AutomationEvent, indent: &str) {
    println!(
        "{indent}Event {} · {} · {}",
        event.id,
        event.kind.as_str(),
        display_time(event.recorded_ms)
    );
    if let Some(session) = event.session_id {
        println!("{indent}  Session {session}");
        if let Some(request) = event.request_id {
            println!("{indent}  Request {request}");
        }
        if let Some(sequence) = event.journal_sequence {
            println!("{indent}  Journal entry {sequence}");
        }
    }
    if let Some(supervisor) = event.supervisor_id {
        println!("{indent}  Supervisor {supervisor}");
    }
}

fn print_json(value: &impl Serialize) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string_pretty(value).context("format schedule JSON")?
    );
    Ok(())
}
