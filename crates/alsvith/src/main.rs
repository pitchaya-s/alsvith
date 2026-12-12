mod auth;
mod cli;
mod memory;
mod setup;
mod tui;

use std::{
    io::{self, IsTerminal, Read},
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
};

use alsvith_core::{Planning, ReasoningEffort};
use alsvith_local::{
    config::{
        ListScope, LoadedConfig, config_path, data_path, skills::Overrides as SkillOverrides,
    },
    engine::{Engine, Invocation, Options, WorkspaceSelection},
    session::{GitReviewTarget, PlanLink},
    store::{Store, WorkspaceFilter},
    tools::sandbox_available,
};
use anyhow::{Context, Result, ensure};
use clap::{Args, Parser, Subcommand};
pub use cli::text::{review_text, safe_text};
use cli::{
    config::ConfigCommand,
    queue::QueueCommand,
    sessions::{SessionCommand, session_command},
    turn::one_turn,
};
use uuid::Uuid;

#[derive(Parser)]
#[command(
    name = "alsvth",
    version = cli::build::VERSION,
    about = "A configurable terminal harness for code, research, and personal work"
)]
struct Cli {
    /// Use a running supervisor's private Unix control socket.
    #[cfg(unix)]
    #[arg(long, global = true, help_heading = "Global options", conflicts_with_all = [
        "config", "data_dir", "profile", "agent", "policy", "connection", "model", "effort", "workspace",
        "no_workspace", "add_dir", "worktree", "share_workspace", "no_share_workspace", "trust_project", "ask_key",
        "enable_skill_group", "disable_skill_group"
    ])]
    socket: Option<PathBuf>,
    /// Read settings from this Lua configuration file.
    #[arg(long, global = true, help_heading = "Global options")]
    config: Option<PathBuf>,
    /// Store sessions and account data in this directory.
    #[arg(long, global = true, help_heading = "Global options")]
    data_dir: Option<PathBuf>,
    /// Select a named profile for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    profile: Option<String>,
    /// Select an agent within the current profile for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    agent: Option<String>,
    /// Select a named approval policy for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    policy: Option<String>,
    /// Select a configured provider ID for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    connection: Option<String>,
    /// Select an exact model ID for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    model: Option<String>,
    /// Select a reasoning effort supported by the active model.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "LEVEL"
    )]
    effort: Option<ReasoningEffort>,
    /// Select a folder for workspace tools. The default is the launch directory.
    #[arg(long, global = true, help_heading = "Global options")]
    workspace: Option<PathBuf>,
    /// Let the file tools also read this folder beside the workspace. Repeat for more folders.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "DIR",
        conflicts_with = "no_workspace"
    )]
    add_dir: Vec<PathBuf>,
    /// Create or reopen a named Git worktree and use it as the workspace.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "NAME",
        conflicts_with = "no_workspace"
    )]
    worktree: Option<String>,
    /// Start in personal mode, without a workspace.
    #[arg(long, global = true, help_heading = "Global options", conflicts_with_all = ["workspace", "share_workspace", "trust_project"])]
    no_workspace: bool,
    /// Allow the selected provider to receive permitted content from this workspace.
    #[arg(long, global = true, help_heading = "Global options")]
    share_workspace: bool,
    /// Withhold automatic workspace access from a remote provider.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        conflicts_with = "share_workspace"
    )]
    no_share_workspace: bool,
    /// Admit the safe fields of .alsvith/config.lua for this invocation.
    #[arg(long, global = true, help_heading = "Global options")]
    trust_project: bool,
    /// Prompt for an ephemeral provider key without echoing it.
    #[arg(long, global = true, help_heading = "Global options")]
    ask_key: bool,
    /// Enable a named skill group for this invocation.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "@GROUP"
    )]
    enable_skill_group: Vec<String>,
    /// Withhold every skill in a group for this invocation.
    #[arg(
        long,
        global = true,
        help_heading = "Global options",
        value_name = "@GROUP"
    )]
    disable_skill_group: Vec<String>,
    /// Reopen the most recent conversation in the terminal interface.
    #[arg(short = 'c', long = "continue", conflicts_with = "resume")]
    continue_latest: bool,
    /// Reopen a conversation in the terminal interface. Without an ID, choose one from the list.
    #[arg(short, long, value_name = "SESSION", num_args = 0..=1)]
    resume: Option<Option<Uuid>>,
    #[command(subcommand)]
    command: Option<Command>,
}

impl Command {
    /// How a command that sends one turn delivers it.
    fn delivery_mut(&mut self) -> Option<&mut Delivery> {
        match self {
            Self::Run(args) => Some(&mut args.delivery),
            Self::CodeReview(args) => Some(&mut args.delivery),
            Self::Invoke(args) => Some(&mut args.delivery),
            Self::Skills {
                command: cli::skills::Command::Run(run),
            } => Some(&mut run.delivery),
            _ => None,
        }
    }
}

#[derive(Subcommand)]
enum Command {
    /// Serve the Agent Client Protocol on standard input and output.
    Acp,
    /// Submit one turn from a prompt or stdin.
    Run(RunArgs),
    /// Review Git changes with a read-only model turn.
    CodeReview(CodeReviewArgs),
    /// Invoke a configured named command.
    Invoke(InvokeArgs),
    /// Summarize earlier context for an existing conversation.
    Compact { session: Uuid },
    /// Configure a model provider interactively.
    Setup,
    /// Connect, inspect or disconnect model providers.
    Auth {
        #[command(subcommand)]
        command: auth::Command,
    },
    /// Validate or inspect configuration.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Inspect, search, export or delete local sessions.
    Sessions {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// Save and restore checkpoints of the selected workspace.
    Checkpoints {
        #[command(subcommand)]
        command: cli::checkpoints::Command,
    },
    /// Create, list or remove named Git worktrees.
    Worktrees {
        #[command(subcommand)]
        command: cli::worktrees::Command,
    },
    /// Inspect or run durable requests.
    Queue {
        #[command(subcommand)]
        command: QueueCommand,
    },
    /// Manage persistent goals and their verification.
    Goals {
        #[command(subcommand)]
        command: cli::goals::GoalCommand,
    },
    /// Preview and supervise reusable Lua task graphs.
    Workflows {
        #[command(subcommand)]
        command: cli::workflows::WorkflowCommand,
    },
    /// Install and supervise automatic workflow launches.
    Schedules {
        #[command(subcommand)]
        command: cli::schedules::ScheduleCommand,
    },
    /// Inspect and decide action reviews from a separate local client.
    Review {
        #[command(subcommand)]
        command: cli::review::Command,
    },
    /// Inspect and answer questions from a running turn.
    Question {
        #[command(subcommand)]
        command: cli::question::Command,
    },
    /// List, inspect or discard saved plans.
    Plans {
        #[command(subcommand)]
        command: cli::plans::Command,
    },
    /// Delegate a scoped task and inspect child sessions.
    Agents {
        #[command(subcommand)]
        command: cli::agents::Command,
    },
    /// Inspect the tools available under the current configuration and workspace.
    Tools {
        #[command(subcommand)]
        command: cli::tools::Command,
    },
    /// Inspect configured MCP servers, or serve Alsvith to MCP clients.
    Mcp {
        /// Inspect servers using a saved conversation's choices.
        #[arg(long, global = true)]
        session: Option<Uuid>,
        #[command(subcommand)]
        command: cli::mcp::Command,
    },
    /// Manage local SKILL.md instructions and run them by name.
    Skills {
        #[command(subcommand)]
        command: cli::skills::Command,
    },
    /// Install and manage plugins that add agents, commands, MCP servers and skills.
    Plugins {
        #[command(subcommand)]
        command: cli::plugins::Command,
    },
    /// Manage user-authored notes scoped to this recipient and workspace.
    Memory {
        #[command(subcommand)]
        command: memory::Command,
    },
    /// Check, back up or restore the local session database.
    Store {
        #[command(subcommand)]
        command: cli::store::Command,
    },
    /// Print a completion script for a shell.
    Completions {
        /// The shell that will load the script.
        shell: clap_complete::Shell,
    },
    /// Print the manual page, or write a page for every command.
    Man {
        /// Write one page per command into this directory.
        #[arg(long, value_name = "DIRECTORY")]
        dir: Option<PathBuf>,
    },
    /// Inspect local execution capabilities.
    Doctor,
}

#[derive(Args)]
struct RunArgs {
    /// Send this prompt, or read it from stdin when omitted or set to '-'.
    prompt: Option<String>,
    /// Inspect and plan under read-only tool limits.
    #[arg(long, conflicts_with = "steer")]
    plan: bool,
    /// Revise this saved plan using the prompt as feedback.
    #[arg(long, value_name = "PLAN_ID", conflicts_with_all = ["plan", "steer", "attach", "output_schema"])]
    revise_plan: Option<Uuid>,
    /// Approve this saved plan and submit its execution turn.
    #[arg(long, value_name = "PLAN_ID", conflicts_with_all = ["prompt", "plan", "revise_plan", "steer", "attach", "output_schema"])]
    apply_plan: Option<Uuid>,
    /// Apply a correction to this run at the next model boundary.
    #[arg(long, value_name = "RUN_ID", requires = "resume", conflicts_with_all = ["output_schema", "attach"])]
    steer: Option<Uuid>,
    /// Validate the final response against a JSON Schema file.
    #[arg(long, value_name = "PATH")]
    output_schema: Option<PathBuf>,
    #[command(flatten)]
    delivery: Delivery,
}

impl RunArgs {
    fn invocation(self) -> Result<(Invocation, Delivery)> {
        let plan = self
            .revise_plan
            .map(PlanLink::Revise)
            .or(self.apply_plan.map(PlanLink::Apply));
        let planning = self.plan || self.revise_plan.is_some();
        let prompt = match self.prompt {
            _ if self.apply_plan.is_some() => String::new(),
            Some(prompt) if prompt != "-" => prompt,
            _ => read_prompt()?,
        };
        let output_schema = self
            .output_schema
            .as_deref()
            .map(alsvith_local::output::read_output_schema)
            .transpose()?;
        Ok((
            Invocation {
                prompt,
                output_schema,
                steer_run: self.steer,
                planning: planning.then(Planning::default),
                plan,
                ..Invocation::default()
            },
            self.delivery,
        ))
    }
}

#[derive(Args)]
struct CodeReviewArgs {
    /// Review committed changes since the merge base with this revision.
    #[arg(long, value_name = "REVISION", conflicts_with = "commit")]
    base: Option<String>,
    /// Review this commit against its first parent.
    #[arg(long, value_name = "REVISION")]
    commit: Option<String>,
    /// Focus the review on this question or area.
    #[arg(long)]
    focus: Option<String>,
    /// Validate the final review against a JSON Schema file.
    #[arg(long, value_name = "PATH")]
    output_schema: Option<PathBuf>,
    #[command(flatten)]
    delivery: Delivery,
}

impl CodeReviewArgs {
    fn invocation(self) -> Result<(Invocation, Delivery)> {
        let target = if let Some(base) = self.base {
            GitReviewTarget::Base(base)
        } else if let Some(commit) = self.commit {
            GitReviewTarget::Commit(commit)
        } else {
            GitReviewTarget::WorkingTree
        };
        let mut invocation = Invocation::for_code_review(target, self.focus.as_deref());
        invocation.output_schema = self
            .output_schema
            .as_deref()
            .map(alsvith_local::output::read_output_schema)
            .transpose()?;
        Ok((invocation, self.delivery))
    }
}

#[derive(Args)]
struct InvokeArgs {
    /// The name of a configured prompt, skill, or workflow command.
    name: String,
    /// Optional text to pass to the command.
    argument: Option<String>,
    #[command(flatten)]
    delivery: Delivery,
}

#[derive(Args)]
struct Delivery {
    #[command(flatten)]
    output: RunOutput,
    /// Continue a local session.
    #[arg(long)]
    resume: Option<Uuid>,
    /// Continue the most recent conversation, the first one that `/sessions` lists.
    #[arg(long = "continue", conflicts_with = "resume")]
    continue_latest: bool,
    /// Reuse a request ID to inspect or run an already admitted prompt.
    #[arg(long)]
    request_id: Option<Uuid>,
    /// Save the prompt in the queue for later execution.
    #[arg(long, conflicts_with_all = ["review", "wait_for_review"])]
    enqueue: bool,
    /// Admit the request for the local queue supervisor to run.
    #[arg(long, conflicts_with_all = ["enqueue", "review", "wait_for_review"])]
    background: bool,
    /// Send a selected text file from the workspace with this turn.
    #[arg(long, value_name = "PATH")]
    attach: Vec<PathBuf>,
    /// Send a PNG, JPEG, GIF or WebP picture from any folder with this turn, such as a
    /// screenshot. It needs no workspace.
    #[arg(long, value_name = "PATH")]
    picture: Vec<PathBuf>,
}

#[derive(Args, Clone, Copy)]
struct RunOutput {
    /// Emit NDJSON events.
    #[arg(long)]
    json: bool,
    /// Allow manual action reviews in the attached terminal.
    #[arg(long, conflicts_with = "json")]
    review: bool,
    /// Wait for reviews and model questions answered by another local client.
    #[arg(long, conflicts_with = "review")]
    wait_for_review: bool,
}

fn main() -> ExitCode {
    cli::build::report_crashes();
    let cli = Cli::parse();
    match dispatch(cli) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{}", safe_text(&format!("{error:#}")));
            ExitCode::from(2)
        }
    }
}

#[tokio::main]
async fn dispatch(mut cli: Cli) -> Result<u8> {
    let continue_latest = cli
        .command
        .as_mut()
        .and_then(Command::delivery_mut)
        .is_some_and(|delivery| delivery.continue_latest);
    #[cfg(unix)]
    if let Some(path) = cli.socket {
        ensure!(
            !continue_latest,
            "--continue reads the local session list. Use --resume SESSION_ID with --socket"
        );
        return cli::client::dispatch(&path, cli.command).await;
    }
    let config_file = cli.config.unwrap_or_else(config_path);
    let data_dir = cli.data_dir.unwrap_or_else(data_path);
    let mut options = Options {
        profile: cli.profile,
        agent: cli.agent,
        policy: cli.policy,
        provider: cli.connection,
        model: cli.model,
        effort: cli.effort,
        discovered_context_window: None,
        workspace: if cli.no_workspace {
            WorkspaceSelection::Personal
        } else {
            cli.workspace.map_or(
                WorkspaceSelection::Configured,
                WorkspaceSelection::Directory,
            )
        },
        folders: cli
            .add_dir
            .iter()
            .map(std::path::absolute)
            .collect::<io::Result<_>>()
            .context("resolve an added folder")?,
        share_workspace: if cli.share_workspace {
            Some(true)
        } else {
            cli.no_share_workspace.then_some(false)
        },
        trust_project: cli.trust_project,
        tool_selection: Default::default(),
        session_extensions: Default::default(),
        skill_overrides: SkillOverrides::from_flags(
            cli.enable_skill_group,
            cli.disable_skill_group,
        )?,
    };
    let launch_scope = cli.worktree.is_some().then_some(ListScope::Workspace);
    let launch = match (cli.continue_latest, cli.resume) {
        (true, _) => tui::Launch::Latest(launch_scope),
        (false, Some(Some(session))) => tui::Launch::Session(session),
        (false, Some(None)) => tui::Launch::Choose(launch_scope),
        (false, None) => tui::Launch::New,
    };
    ensure!(
        cli.command.is_none() || matches!(launch, tui::Launch::New),
        "--continue and --resume before a command reopen a conversation in the terminal interface. Use `alsvth run --continue` or `alsvth run --resume SESSION` to send one prompt to a saved session"
    );
    if cli.command.is_none() {
        ensure!(
            io::stdin().is_terminal() && io::stdout().is_terminal(),
            "use `alsvth run` when piping input or output"
        );
    }
    if matches!(&cli.command, Some(Command::Acp)) {
        ensure!(
            !cli.ask_key && !cli.no_workspace,
            "ACP uses configured credentials and the editor's workspace"
        );
    }
    let _worktree = if let Some(name) = cli.worktree {
        ensure!(
            !matches!(&cli.command, Some(Command::Worktrees { .. })),
            "use --workspace to select the source repository for worktree commands"
        );
        let worktree =
            cli::worktrees::session(&name, &config_file, &data_dir, &options.workspace).await?;
        options.workspace = WorkspaceSelection::Directory(worktree.workspace.clone());
        Some(worktree)
    } else {
        None
    };
    if continue_latest && let Some(delivery) = cli.command.as_mut().and_then(Command::delivery_mut)
    {
        let session = latest_session(&config_file, &data_dir, &options, launch_scope).await?;
        delivery.resume = Some(session);
    }
    match cli.command {
        Some(Command::Acp) => cli::acp::serve(config_file, data_dir, options).await?,
        Some(Command::Setup) => setup::run(&config_file, &data_dir).await?,
        Some(Command::Auth { command }) => auth::run(&config_file, &data_dir, command).await?,
        Some(Command::Doctor) => {
            println!("Version: {}", cli::build::VERSION);
            println!("OS: {}", std::env::consts::OS);
            println!(
                "Configuration: {}",
                safe_text(&config_file.display().to_string())
            );
            println!("Sessions: {}", safe_text(&data_dir.display().to_string()));
            println!(
                "Contained process execution: {}",
                if sandbox_available().await {
                    "available"
                } else {
                    "unavailable"
                }
            );
        }
        Some(Command::Config {
            command: ConfigCommand::Edit { from },
        }) => cli::config::edit(config_file, from, &options).await?,
        Some(Command::Config { command }) => cli::config::inspect(config_file, command, &options)?,
        Some(Command::Compact { session }) => {
            let engine =
                load_for_delivery(config_file, data_dir, &options, cli.ask_key, Some(session))
                    .await?;
            return cli::context::compact(&engine, session).await;
        }
        Some(Command::Sessions { command }) => {
            return session_command(
                Store::open(&data_dir)?,
                command,
                config_file,
                &options,
                cli.ask_key,
            )
            .await;
        }
        Some(Command::Checkpoints { command }) => {
            let store = Store::open(&data_dir)?;
            let config = LoadedConfig::load(config_file)?;
            cli::checkpoints::run(&store, &config, &options, command).await?;
        }
        Some(Command::Worktrees { command }) => {
            cli::worktrees::run(command, &config_file, &data_dir, &options.workspace).await?;
        }
        Some(Command::Queue {
            command: QueueCommand::Run { session, output },
        }) => {
            let engine = load_for_queue_session(
                config_file,
                Store::open(&data_dir)?,
                &options,
                cli.ask_key,
                session,
            )
            .await?;
            return cli::turn::run_queued(engine, session, output).await;
        }
        Some(Command::Queue {
            command: QueueCommand::Recover { request, output },
        }) => {
            let store = Store::open(&data_dir)?;
            let session = store.request(request).await?.session_id;
            let engine =
                load_for_queue_session(config_file, store, &options, cli.ask_key, session).await?;
            return cli::turn::recover(engine, session, request, output).await;
        }
        Some(Command::Queue {
            command: QueueCommand::Serve { listen, worker },
        }) => {
            let engine = Engine::load_for_supervisor(
                Arc::new(LoadedConfig::load(config_file)?),
                Store::open(&data_dir)?,
                &options,
                ephemeral_key(cli.ask_key)?,
            )
            .await?;
            cli::background::serve(engine, &options, &worker, listen).await?;
        }
        Some(Command::Queue { command }) => {
            cli::queue::inspect_queue(Store::open(&data_dir)?, command).await?;
        }
        Some(Command::Goals {
            command: cli::goals::GoalCommand::Start(start),
        }) => {
            let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
            cli::goals::start(&engine, start).await?;
        }
        Some(Command::Goals {
            command: cli::goals::GoalCommand::Assign { id, json },
        }) => {
            let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
            cli::goals::assign(&engine, id, json).await?;
        }
        Some(Command::Goals {
            command: cli::goals::GoalCommand::Complete { id, evidence },
        }) => {
            let store = Store::open(&data_dir)?;
            if store.goal_requires_verified_acceptance(id).await? {
                let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
                cli::goals::accept_verified(&engine, id, evidence).await?;
            } else {
                cli::goals::inspect(store, cli::goals::GoalCommand::Complete { id, evidence })
                    .await?;
            }
        }
        Some(Command::Goals { command }) => {
            cli::goals::inspect(Store::open(&data_dir)?, command).await?;
        }
        Some(Command::Workflows { command }) => {
            cli::workflows::run(command, config_file, data_dir, &options, cli.ask_key).await?;
        }
        Some(Command::Schedules { command }) => {
            cli::schedules::run(command, config_file, data_dir, &options, cli.ask_key).await?;
        }
        Some(Command::Review { command }) => {
            let sessions = alsvith_local::service::SessionService::new(Store::open(&data_dir)?);
            cli::review::run(cli::review::Access::Local(&sessions), command).await?;
        }
        Some(Command::Question { command }) => {
            let sessions = alsvith_local::service::SessionService::new(Store::open(&data_dir)?);
            cli::question::run(cli::question::Access::Local(&sessions), command).await?;
        }
        Some(Command::Plans { command }) => {
            let sessions = alsvith_local::service::SessionService::new(Store::open(&data_dir)?);
            cli::plans::run(cli::plans::Access::Local(&sessions), command).await?;
        }
        Some(Command::Agents { command }) => {
            return cli::agents::run(command, config_file, data_dir, &options, cli.ask_key).await;
        }
        Some(Command::Tools { command }) => {
            let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
            cli::tools::inspect(&engine, command)?;
        }
        Some(Command::Mcp { session, command }) => {
            cli::mcp::run(
                command,
                config_file,
                data_dir,
                options,
                cli.ask_key,
                session,
            )
            .await?;
        }
        Some(Command::Skills { command }) => {
            return cli::skills::run(command, config_file, data_dir, &options, cli.ask_key).await;
        }
        Some(Command::Plugins { command }) => cli::plugins::run(command, config_file)?,
        Some(Command::Memory { command }) => {
            let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
            memory::run(&engine, command).await?;
        }
        Some(Command::Store { command }) => return cli::store::run(&data_dir, command).await,
        Some(Command::Completions { shell }) => {
            cli::shell::completions(<Cli as clap::CommandFactory>::command(), shell)?;
        }
        Some(Command::Man { dir }) => {
            cli::shell::manual(<Cli as clap::CommandFactory>::command(), dir)?;
        }
        Some(Command::Run(args)) => {
            let (invocation, mut delivery) = args.invocation()?;
            if let Some(plan) = invocation.plan
                && delivery.resume.is_none()
            {
                let sessions = alsvith_local::service::SessionService::new(Store::open(&data_dir)?);
                delivery.resume =
                    Some(sessions.plan(plan.draft()).await?.summary.target.session_id);
            }
            let engine = load_for_delivery(
                config_file,
                data_dir,
                &options,
                cli.ask_key,
                delivery.resume,
            )
            .await?;
            return one_turn(engine, invocation, delivery).await;
        }
        Some(Command::CodeReview(args)) => {
            let (invocation, delivery) = args.invocation()?;
            let engine = Engine::load_for_code_review(
                Arc::new(LoadedConfig::load(config_file)?),
                Store::open(&data_dir)?,
                &options,
                ephemeral_key(cli.ask_key)?,
                delivery.resume,
            )
            .await?;
            return one_turn(engine, invocation, delivery).await;
        }
        Some(Command::Invoke(args)) => {
            let engine = load_for_delivery(
                config_file,
                data_dir,
                &options,
                cli.ask_key,
                args.delivery.resume,
            )
            .await?;
            let command = engine.command(&args.name, args.argument.as_deref().unwrap_or(""))?;
            cli::skills::emit_warnings(&command.warnings);
            return one_turn(engine, command.invocation, args.delivery).await;
        }
        None => {
            let config = LoadedConfig::load(config_file.clone())?;
            if config.settings.providers.is_empty() && !tui::configure(&config, &data_dir).await? {
                return Ok(0);
            }
            let engine = load(config_file, data_dir, &options, cli.ask_key).await?;
            tui::run(engine, options, cli.ask_key, launch).await?;
        }
    }
    Ok(0)
}

/// The conversation that `/sessions` lists first for this workspace and list scope.
async fn latest_session(
    config_file: &std::path::Path,
    data_dir: &std::path::Path,
    options: &Options,
    scope: Option<ListScope>,
) -> Result<Uuid> {
    let config = LoadedConfig::load(config_file.to_owned())?;
    let settings = &config.settings.workspace;
    let filter = match scope.unwrap_or(settings.list_scope) {
        ListScope::Global => WorkspaceFilter::Global,
        ListScope::Session | ListScope::Workspace => WorkspaceFilter::Workspace(
            options
                .workspace
                .resolve(settings)?
                .map(|path| path.display().to_string()),
        ),
    };
    let latest = Store::open(data_dir)?
        .list_sessions(1, filter.into(), Vec::new())
        .await?;
    latest
        .first()
        .map(|session| session.id)
        .context("there is no earlier conversation to continue")
}

async fn load(
    config_file: PathBuf,
    data_dir: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<Engine> {
    let config = Arc::new(LoadedConfig::load(config_file)?);
    load_engine(config, data_dir, options, ask_key).await
}

async fn load_engine(
    config: Arc<LoadedConfig>,
    data_dir: PathBuf,
    options: &Options,
    ask_key: bool,
) -> Result<Engine> {
    Engine::load(
        config,
        Store::open(&data_dir)?,
        options,
        ephemeral_key(ask_key)?,
    )
    .await
}

async fn load_for_delivery(
    config_file: PathBuf,
    data_dir: PathBuf,
    options: &Options,
    ask_key: bool,
    resume: Option<Uuid>,
) -> Result<Engine> {
    let Some(session) = resume else {
        return load(config_file, data_dir, options, ask_key).await;
    };
    let config = Arc::new(LoadedConfig::load(config_file)?);
    Engine::load_for_resume(
        config,
        Store::open(&data_dir)?,
        options,
        ephemeral_key(ask_key)?,
        session,
    )
    .await
}

async fn load_for_queue_session(
    config_file: PathBuf,
    store: Store,
    options: &Options,
    ask_key: bool,
    session: Uuid,
) -> Result<Engine> {
    let config = Arc::new(LoadedConfig::load(config_file)?);
    Engine::load_for_queued_session(config, store, options, ephemeral_key(ask_key)?, session).await
}

fn ephemeral_key(ask_key: bool) -> Result<Option<String>> {
    Ok(ask_key
        .then(|| rpassword::prompt_password("API key for this invocation (hidden): "))
        .transpose()?)
}

fn read_prompt() -> Result<String> {
    ensure!(
        !io::stdin().is_terminal(),
        "provide a prompt argument or pipe UTF-8 prompt text"
    );
    let mut input = String::new();
    io::stdin()
        .take(256 * 1024 + 1)
        .read_to_string(&mut input)?;
    ensure!(input.len() <= 256 * 1024, "prompt exceeds 256 KiB");
    Ok(input)
}
