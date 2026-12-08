use std::{
    collections::BTreeMap,
    io::{self, IsTerminal, Write},
    path::PathBuf,
    sync::Arc,
};

use alsvith_local::{
    config::{
        LoadedConfig, Workflow, WorkflowPlan,
        workflow::{ArtifactCondition, InputValue},
    },
    engine::Options,
    store::{
        Store,
        workflows::{ArtifactInfo, WorkflowControl, WorkflowInfo, WorkflowRun},
    },
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use uuid::Uuid;

use crate::{load_engine, safe_text};

#[derive(Subcommand)]
pub(crate) enum WorkflowCommand {
    /// List configured workflow templates.
    Templates {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Resolve inputs and preview the task graph locally.
    Plan {
        #[command(flatten)]
        selection: Selection,
        /// Print the resolved task graph in Mermaid format.
        #[arg(long, conflicts_with = "json")]
        mermaid: bool,
    },
    /// Save a workflow run and its goals for the queue supervisor.
    Start {
        #[command(flatten)]
        selection: Selection,
        /// Reuse a caller-provided ID to retry the same launch.
        #[arg(long, value_name = "RUN_ID")]
        id: Option<Uuid>,
        /// Save every task under a workflow-wide hold.
        #[arg(long)]
        paused: bool,
    },
    /// List saved workflow runs.
    List {
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect current task outcomes and settled usage.
    Show {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Inspect launch and workflow control history.
    History {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// List declared workflow outputs and their accepted digests.
    Artifacts {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Export one accepted artifact as bytes on redirected stdout.
    Artifact {
        id: Uuid,
        task: String,
        name: String,
    },
    /// Hold automatic execution across the workflow's tasks.
    Pause { id: Uuid },
    /// Release the workflow-wide hold.
    Resume { id: Uuid },
    /// Cancel active and pending tasks in the run.
    Cancel { id: Uuid },
    /// Remove a settled run's workflow record and retain its task sessions.
    Forget {
        id: Uuid,
        /// Confirm removal of the workflow's record and artifact snapshots.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
pub(crate) struct Selection {
    name: String,
    /// Bind a declared workflow input. Repeat for additional inputs.
    #[arg(long = "input", value_name = "NAME=VALUE")]
    inputs: Vec<String>,
    /// Print the result as JSON.
    #[arg(long)]
    json: bool,
}

impl Selection {
    fn compile(&self, config: &LoadedConfig) -> Result<WorkflowPlan> {
        config
            .settings
            .workflows
            .get(&self.name)
            .with_context(|| format!("unknown workflow {:?}", self.name))?
            .plan(&self.name, &self.inputs)
    }
}

pub(crate) async fn run(
    command: WorkflowCommand,
    config_file: PathBuf,
    data_dir: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<()> {
    match command {
        WorkflowCommand::Templates { json } => {
            let config = LoadedConfig::load(config_file)?;
            if json {
                print_json(&config.settings.workflows)?;
            } else {
                if config.settings.workflows.is_empty() {
                    println!("No workflows configured.");
                }
                for (name, template) in &config.settings.workflows {
                    match template {
                        Workflow::Conversation(workflow) => {
                            println!("{name} · {} conversation steps", workflow.steps.len())
                        }
                        Workflow::Graph(workflow) => println!(
                            "{name} · {} tasks{}",
                            workflow.tasks.len(),
                            workflow
                                .description
                                .as_deref()
                                .map(|description| format!(" · {}", safe_text(description)))
                                .unwrap_or_default()
                        ),
                    }
                }
            }
            Ok(())
        }
        WorkflowCommand::Plan { selection, mermaid } => {
            let config = LoadedConfig::load(config_file)?;
            let plan = selection.compile(&config)?;
            if selection.json {
                print_json(&plan)
            } else if mermaid {
                print_mermaid(&plan);
                Ok(())
            } else {
                print_plan(&plan);
                Ok(())
            }
        }
        WorkflowCommand::Start {
            selection,
            id,
            paused,
        } => {
            let config = Arc::new(LoadedConfig::load(config_file)?);
            let plan = selection.compile(&config)?;
            let engine = load_engine(config, data_dir, options, ask_key).await?;
            let run = engine
                .start_workflow(options, id.unwrap_or_else(Uuid::new_v4), plan, paused)
                .await?;
            show(&run, selection.json)
        }
        command => inspect(Store::open(&data_dir)?, command).await,
    }
}

async fn inspect(store: Store, command: WorkflowCommand) -> Result<()> {
    match command {
        WorkflowCommand::List { json } => {
            let runs = store.workflow_runs().await?;
            if json {
                return print_json(&runs);
            }
            if runs.is_empty() {
                println!("No workflow runs saved.");
            }
            for run in &runs {
                line(run);
            }
        }
        WorkflowCommand::Show { id, json } => show(&store.workflow(id).await?, json)?,
        WorkflowCommand::History { id, json } => {
            let events = store.workflow_history(id).await?;
            if json {
                return print_json(&events);
            }
            for event in events {
                println!(
                    "{} · {} · {}",
                    event.sequence,
                    event.recorded_at,
                    safe_text(&event.action)
                );
            }
        }
        WorkflowCommand::Artifacts { id, json } => {
            let artifacts = store.workflow_artifacts(id).await?;
            if json {
                return print_json(&artifacts);
            }
            if artifacts.is_empty() {
                println!("No workflow outputs declared.");
            }
            for artifact in &artifacts {
                artifact_line(artifact);
            }
        }
        WorkflowCommand::Artifact { id, task, name } => {
            let stdout = io::stdout();
            ensure!(
                !stdout.is_terminal(),
                "redirect stdout to export artifact bytes"
            );
            let bytes = store.workflow_artifact(id, task, name).await?;
            stdout.lock().write_all(&bytes)?;
        }
        WorkflowCommand::Pause { id } => show(
            &store.control_workflow(id, WorkflowControl::Pause).await?,
            false,
        )?,
        WorkflowCommand::Resume { id } => show(
            &store.control_workflow(id, WorkflowControl::Resume).await?,
            false,
        )?,
        WorkflowCommand::Cancel { id } => show(
            &store.control_workflow(id, WorkflowControl::Cancel).await?,
            false,
        )?,
        WorkflowCommand::Forget { id, yes } => {
            ensure!(yes, "pass --yes to forget workflow {id}");
            store.forget_workflow(id).await?;
            println!("Forgot workflow {id}");
        }
        _ => anyhow::bail!("select a saved workflow run"),
    }
    Ok(())
}

fn print_plan(plan: &WorkflowPlan) {
    println!("{}", safe_text(&plan.name));
    if let Some(description) = &plan.description {
        println!("{}", safe_text(description));
    }
    for task in &plan.tasks {
        println!(
            "\n{} · {}",
            task.key,
            task.profile.as_deref().unwrap_or("current profile")
        );
        if let Some(reason) = &task.skip {
            println!("Skipped · {}", safe_text(reason));
        }
        if !task.after.is_empty() {
            println!("After {}", task.after.join(", "));
        }
        if let Some(condition) = &task.when {
            println!("When {}", describe_condition(condition));
        }
        println!(
            "{}\nAcceptance\n{}",
            safe_text(&task.goal.objective),
            safe_text(&task.goal.acceptance)
        );
        for attachment in &task.goal.attachments {
            println!(
                "Attachment {}",
                safe_text(&attachment.display().to_string())
            );
        }
        for (name, input) in &task.inputs {
            println!("Input {name} from {}.{}", input.task, input.output);
        }
        for (name, output) in &task.outputs {
            println!(
                "Output {name} · {} · {}",
                output.kind.as_str(),
                safe_text(&output.path.display().to_string())
            );
        }
        for check in &task.goal.checks {
            println!("{}", safe_text(&check.description()));
        }
        for check in &task.goal.report_checks {
            println!("{}", safe_text(&check.description()));
        }
    }
}

fn print_mermaid(plan: &WorkflowPlan) {
    println!("flowchart TD");
    let indices: BTreeMap<_, _> = plan
        .tasks
        .iter()
        .enumerate()
        .map(|(index, task)| (task.key.as_str(), index))
        .collect();
    for (index, task) in plan.tasks.iter().enumerate() {
        let state = if task.skip.is_some() {
            " (skipped)"
        } else if task.when.is_some() {
            " (conditional)"
        } else {
            ""
        };
        println!("  task{index}[\"{}{state}\"]", task.key);
        for parent in &task.after {
            println!("  task{} --> task{index}", indices[parent.as_str()]);
        }
    }
}

fn describe_condition(condition: &ArtifactCondition) -> String {
    let expected = match &condition.equals {
        InputValue::String(text) => format!("{text:?}"),
        InputValue::Integer(number) => number.to_string(),
        InputValue::Boolean(flag) => flag.to_string(),
    };
    format!(
        "{}.{} · JSON pointer {:?} equals {}",
        condition.artifact.task,
        condition.artifact.output,
        condition.pointer,
        safe_text(&expected)
    )
}

fn line(run: &WorkflowInfo) {
    println!(
        "{} · {} · {} · {}/{} accepted · {} skipped",
        run.id,
        safe_text(&run.name),
        run.status.as_str(),
        run.completed,
        run.task_count - run.skipped,
        run.skipped
    );
}

fn show(run: &WorkflowRun, json: bool) -> Result<()> {
    if json {
        return print_json(run);
    }
    line(&run.info);
    if let Some(workspace) = &run.info.workspace {
        println!("Workspace {}", safe_text(workspace));
    }
    if let Some(event) = &run.source_event {
        println!("Source event {} · {}", event.id, event.kind.as_str());
    }
    println!("{} settled model tokens", run.spent.total_tokens());
    if let Some(cost) = run.spent.cost_usd {
        println!("Estimated model charges ${cost}");
    }
    for task in &run.tasks {
        if let Some(reason) = &task.skipped {
            println!("\n{} · skipped · {}", task.key, safe_text(reason));
        } else if let Some(goal) = &task.goal {
            println!(
                "\n{} · {} · {} · {}",
                task.key,
                goal.status_label(),
                safe_text(&goal.profile),
                goal.id
            );
            if let Some(progress) = &goal.progress {
                println!("{}", safe_text(progress));
            }
            if let Some(detail) = &goal.detail
                && goal.progress.as_ref() != Some(detail)
            {
                println!("{}", safe_text(detail));
            }
        }
        if let Some(branch) = &task.when {
            let verdict = branch.verdict.map_or("pending", |verdict| verdict.as_str());
            println!(
                "Condition {verdict} · {}",
                describe_condition(&branch.condition)
            );
            if let Some(digest) = &branch.source_sha256 {
                println!("Source SHA-256 {digest}");
            }
        }
        for (name, input) in &task.inputs {
            println!("Input {name} from {}.{}", input.task, input.output);
        }
    }
    if !run.artifacts.is_empty() {
        println!("\nArtifacts");
        for artifact in &run.artifacts {
            artifact_line(artifact);
        }
    }
    Ok(())
}

fn artifact_line(artifact: &ArtifactInfo) {
    let publication = if let Some(published) = &artifact.publication {
        format!(
            "{} bytes · SHA-256 {}",
            published.size,
            safe_text(&published.sha256)
        )
    } else if let Some(reason) = &artifact.skipped {
        format!("skipped · {}", safe_text(reason))
    } else {
        "awaiting acceptance".into()
    };
    println!(
        "{}.{} · {} · {} · {publication}",
        artifact.task,
        artifact.name,
        artifact.kind.as_str(),
        safe_text(&artifact.path.display().to_string())
    );
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}
