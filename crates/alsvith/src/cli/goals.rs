use std::path::PathBuf;

use alsvith_core::{
    DEFAULT_GOAL_TURNS, FileCheck, Goal, GoalRevision, GoalSchedule, GoalSpec, ReportCheck, Usd,
};
use alsvith_local::{
    engine::Engine,
    output::read_output_schema,
    store::{GoalControl, Store},
};
use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use uuid::Uuid;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum GoalCommand {
    /// Save a goal for the queue supervisor.
    Start(StartGoal),
    /// List local goals and their current state.
    List {
        /// List goals eligible for a new turn, ordered by priority.
        #[arg(long)]
        ready: bool,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect a goal, its worker, and any blockers.
    Show {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Read the goal's committed progress and verification history.
    History {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Change the plan between settled turns.
    Revise(ReviseGoal),
    /// Bind a paused or blocked goal to the selected profile and connection.
    Assign {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Hold the goal at its next execution boundary.
    Pause { id: Uuid },
    /// Continue a saved goal.
    Resume {
        id: Uuid,
        /// Raise the goal's cumulative turn limit.
        #[arg(long)]
        max_turns: Option<u32>,
    },
    /// Cancel outstanding work and retain the goal's history.
    Cancel { id: Uuid },
    /// Record the user's acceptance evidence.
    Complete {
        id: Uuid,
        /// Record what you verified before accepting the goal.
        #[arg(long)]
        evidence: String,
    },
}

#[derive(Args)]
pub(crate) struct StartGoal {
    /// Describe the result the goal should produce.
    objective: String,
    /// Set the criteria used to accept the goal.
    #[arg(long)]
    acceptance: String,
    /// Limit the number of turns the goal may run.
    #[arg(long, default_value_t = DEFAULT_GOAL_TURNS)]
    max_turns: u32,
    /// Limit elapsed time for the goal, including pauses and downtime.
    #[arg(long)]
    max_seconds: Option<u64>,
    /// Limit cumulative input and output tokens across goal turns.
    #[arg(long)]
    total_tokens: Option<u64>,
    /// Limit the goal's cumulative estimated model charge in US dollars.
    #[arg(long, value_parser = parse_usd)]
    cost_usd: Option<Usd>,
    /// Run higher-priority ready goals first.
    #[arg(long, default_value_t = 0, allow_hyphen_values = true)]
    priority: i16,
    /// Wait for this goal to be accepted. Repeat for additional prerequisites.
    #[arg(long, value_name = "GOAL_ID")]
    after: Vec<Uuid>,
    /// Save the plan in a paused state until you resume it.
    #[arg(long)]
    paused: bool,
    /// Require this workspace file to contain the supplied literal text.
    #[arg(long = "check", value_name = "PATH=TEXT", value_parser = parse_check)]
    checks: Vec<FileCheck>,
    /// Require the exact SHA-256 digest of a workspace file.
    #[arg(long = "check-sha256", value_name = "PATH=DIGEST", value_parser = parse_sha256_check)]
    sha256_checks: Vec<FileCheck>,
    /// Validate a workspace JSON file using a local JSON Schema document.
    #[arg(long = "check-json", value_name = "PATH=SCHEMA_FILE", value_parser = parse_json_check)]
    json_checks: Vec<JsonCheckArgs>,
    /// Require literal text in the latest committed model report.
    #[arg(long = "check-report", value_name = "TEXT")]
    report_contains: Vec<String>,
    /// Require the entire committed report to equal this text.
    #[arg(long = "check-report-exact", value_name = "TEXT")]
    report_equals: Vec<String>,
    /// Require the committed report to contain a JSON value matching a local schema.
    #[arg(long = "check-report-json", value_name = "SCHEMA_FILE")]
    report_json: Vec<PathBuf>,
    /// Attach a scoped workspace text file when each goal turn starts.
    #[arg(long = "attach", value_name = "PATH")]
    attachments: Vec<PathBuf>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Args)]
pub(crate) struct ReviseGoal {
    id: Uuid,
    /// Replace the goal's objective with this text.
    #[arg(long)]
    objective: Option<String>,
    /// Set the criteria used to accept the goal.
    #[arg(long)]
    acceptance: Option<String>,
    /// Run higher-priority ready goals first.
    #[arg(long, allow_hyphen_values = true)]
    priority: Option<i16>,
    /// Replace the prerequisite list. Repeat for each required goal.
    #[arg(long, value_name = "GOAL_ID", conflicts_with = "clear_prerequisites")]
    after: Vec<Uuid>,
    /// Remove every prerequisite from this goal.
    #[arg(long)]
    clear_prerequisites: bool,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Clone)]
struct JsonCheckArgs {
    artifact: PathBuf,
    schema: PathBuf,
}

pub(crate) async fn start(engine: &Engine, args: StartGoal) -> Result<()> {
    let mut checks = args.checks;
    checks.extend(args.sha256_checks);
    if !args.json_checks.is_empty() {
        let schemas = tokio::task::spawn_blocking(move || {
            args.json_checks
                .into_iter()
                .map(|check| {
                    let schema = read_output_schema(&check.schema)
                        .with_context(|| format!("load check schema {}", check.schema.display()))?;
                    Ok(FileCheck::JsonSchema {
                        path: check.artifact,
                        schema,
                    })
                })
                .collect::<Result<Vec<_>>>()
        })
        .await??;
        checks.extend(schemas);
    }
    let mut report_checks: Vec<_> = args
        .report_contains
        .into_iter()
        .map(|contains| ReportCheck::Contains { contains })
        .chain(
            args.report_equals
                .into_iter()
                .map(|equals| ReportCheck::Equals { equals }),
        )
        .collect();
    if !args.report_json.is_empty() {
        let schemas = tokio::task::spawn_blocking(move || {
            args.report_json
                .into_iter()
                .map(|path| {
                    let schema = read_output_schema(&path)
                        .with_context(|| format!("load report schema {}", path.display()))?;
                    Ok(ReportCheck::JsonSchema { schema })
                })
                .collect::<Result<Vec<_>>>()
        })
        .await??;
        report_checks.extend(schemas);
    }
    let goal = engine
        .start_goal(
            GoalSpec {
                objective: args.objective,
                acceptance: args.acceptance,
                max_turns: args.max_turns,
                max_seconds: args.max_seconds,
                total_tokens: args.total_tokens,
                cost_usd: args.cost_usd,
                priority: args.priority,
                checks,
                report_checks,
                attachments: args.attachments,
            },
            GoalSchedule {
                after: args.after,
                paused: args.paused,
            },
        )
        .await?;
    show(&goal, args.json)
}

pub(crate) async fn assign(engine: &Engine, id: Uuid, json: bool) -> Result<()> {
    show(&engine.assign_goal(id).await?, json)
}

pub(crate) async fn accept_verified(engine: &Engine, id: Uuid, evidence: String) -> Result<()> {
    show(&engine.accept_verified_goal(id, evidence).await?, false)
}

pub(crate) async fn inspect(store: Store, command: GoalCommand) -> Result<()> {
    let control = match command {
        GoalCommand::List { ready, json } => {
            let goals = store.goals(ready).await?;
            if json {
                println!("{}", serde_json::to_string(&goals)?);
            } else if goals.is_empty() {
                println!(
                    "{}",
                    if ready {
                        "No goals ready for a new turn."
                    } else {
                        "No goals saved."
                    }
                );
            } else {
                for goal in &goals {
                    line(goal);
                }
            }
            return Ok(());
        }
        GoalCommand::Revise(args) => {
            let goal = store
                .revise_goal(
                    args.id,
                    GoalRevision {
                        objective: args.objective,
                        acceptance: args.acceptance,
                        priority: args.priority,
                        after: (args.clear_prerequisites || !args.after.is_empty())
                            .then_some(args.after),
                    },
                )
                .await?;
            return show(&goal, args.json);
        }
        GoalCommand::Show { id, json } => return show(&store.goal(id).await?, json),
        GoalCommand::History { id, json } => {
            let events = store.goal_history(id).await?;
            if json {
                println!("{}", serde_json::to_string(&events)?);
            } else {
                for event in events {
                    println!(
                        "{} · {} · {}\n{}",
                        event.sequence,
                        event.recorded_at,
                        event.status.as_str(),
                        safe_text(&event.detail)
                    );
                }
            }
            return Ok(());
        }
        GoalCommand::Pause { id } => (id, GoalControl::Pause),
        GoalCommand::Resume { id, max_turns } => (id, GoalControl::Resume { max_turns }),
        GoalCommand::Cancel { id } => (id, GoalControl::Cancel),
        GoalCommand::Complete { id, evidence } => (id, GoalControl::Complete(evidence)),
        GoalCommand::Start(_) | GoalCommand::Assign { .. } => {
            bail!("starting or assigning a goal requires a model connection")
        }
    };
    show(&store.control_goal(control.0, control.1).await?, false)
}

fn line(goal: &Goal) {
    println!(
        "{} · {} · {} · {}/{} turns · {}",
        goal.id,
        goal.status_label(),
        safe_text(&goal.profile),
        goal.turns,
        goal.spec.max_turns,
        safe_text(goal.spec.objective.lines().next().unwrap_or_default()),
    );
}

fn show(goal: &Goal, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(goal)?);
        return Ok(());
    }
    line(goal);
    println!("Model {}", safe_text(&goal.model));
    if let Some(workspace) = &goal.workspace {
        println!("Workspace {}", safe_text(workspace));
    }
    println!("Priority {}", goal.spec.priority);
    if let Some(workflow) = goal.workflow {
        println!("Workflow {workflow}");
    }
    if goal.spec.objective.lines().count() > 1 {
        println!("Objective\n{}", safe_text(&goal.spec.objective));
    }
    println!("Acceptance criteria\n{}", safe_text(&goal.spec.acceptance));
    if !goal.spec.checks.is_empty() {
        println!("File checks");
        for check in &goal.spec.checks {
            println!("{}", safe_text(&check.description()));
        }
    }
    if !goal.spec.report_checks.is_empty() {
        println!("Report checks");
        for check in &goal.spec.report_checks {
            println!("{}", safe_text(&check.description()));
        }
    }
    for attachment in &goal.spec.attachments {
        println!(
            "Attachment {}",
            safe_text(&attachment.display().to_string())
        );
    }
    if !goal.prerequisites.is_empty() {
        println!("Prerequisites");
        for prerequisite in &goal.prerequisites {
            println!("{} · {}", prerequisite.id, prerequisite.status.as_str());
        }
    }
    if let Some(request) = goal.current_request {
        println!("Current request {request}");
    }
    println!("{} settled model tokens", goal.spent.total_tokens());
    if let Some(cost) = goal.spent.cost_usd {
        println!("Estimated model charges ${cost}");
    }
    if let Some(progress) = &goal.progress {
        println!("Latest checkpoint\n{}", safe_text(progress));
    }
    if let Some(detail) = &goal.detail
        && goal.progress.as_ref() != Some(detail)
    {
        println!("{}", safe_text(detail));
    }
    Ok(())
}

fn parse_check(text: &str) -> Result<FileCheck, String> {
    let (path, contains) = text.split_once('=').ok_or("use PATH=TEXT")?;
    Ok(FileCheck::Contains {
        path: PathBuf::from(path),
        contains: contains.into(),
    })
}

fn parse_sha256_check(text: &str) -> Result<FileCheck, String> {
    let (path, sha256) = text.split_once('=').ok_or("use PATH=DIGEST")?;
    Ok(FileCheck::Sha256 {
        path: path.into(),
        sha256: sha256.into(),
    })
}

fn parse_json_check(text: &str) -> Result<JsonCheckArgs, String> {
    let (artifact, schema) = text.split_once('=').ok_or("use PATH=SCHEMA_FILE")?;
    Ok(JsonCheckArgs {
        artifact: artifact.into(),
        schema: schema.into(),
    })
}

fn parse_usd(text: &str) -> Result<Usd, String> {
    text.parse::<f64>()
        .map_err(|error| error.to_string())?
        .try_into()
        .map_err(str::to_owned)
}
