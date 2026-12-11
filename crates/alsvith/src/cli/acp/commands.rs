use agent_client_protocol::{
    Result as AcpResult,
    schema::{
        AvailableCommand, AvailableCommandInput, AvailableCommandsUpdate, SessionNotification,
        SessionUpdate, UnstructuredCommandInput,
    },
};
use alsvith_core::Planning;
use alsvith_local::{
    config::Workflow,
    engine::{Engine, Invocation, PreparedCommand},
};
use anyhow::Result;
use uuid::Uuid;

use super::Connection;
use crate::safe_text;

const CODE_REVIEW: &str = "code-review";
const PLAN: &str = "plan";

pub(super) fn announce(engine: &Engine, session: Uuid, connection: &Connection) -> AcpResult<()> {
    let settings = &engine.config.settings;
    let mut commands = vec![entry(PLAN, "Draft a read-only plan", "Task to plan")];
    if engine.can_review_git() {
        commands.push(entry(
            CODE_REVIEW,
            "Review Git changes",
            "working, base REVISION, or commit REVISION, with optional focus",
        ));
    }
    for (name, command) in settings
        .commands
        .iter()
        .filter(|(_, command)| command.enabled)
    {
        if let Some(workflow) = &command.workflow
            && !matches!(
                settings.workflows.get(workflow),
                Some(Workflow::Conversation(_))
            )
        {
            continue;
        }
        let description = safe_text(command.description.as_deref().unwrap_or(&command.kind));
        for name in std::iter::once(name).chain(&command.aliases) {
            if !matches!(name.as_str(), CODE_REVIEW | PLAN) {
                commands.push(entry(name, &description, "Optional instructions"));
            }
        }
    }
    commands.sort_unstable_by(|left, right| left.name.cmp(&right.name));
    connection.send_notification(SessionNotification::new(
        session.to_string(),
        SessionUpdate::AvailableCommandsUpdate(AvailableCommandsUpdate::new(commands)),
    ))
}

fn entry(name: &str, description: &str, hint: &str) -> AvailableCommand {
    AvailableCommand::new(name, description).input(AvailableCommandInput::Unstructured(
        UnstructuredCommandInput::new(hint),
    ))
}

pub(super) fn split<'a>(engine: &Engine, text: &'a str) -> Option<(&'a str, &'a str)> {
    let slash = text.trim_start().strip_prefix('/')?;
    let (name, argument) = slash.split_once(char::is_whitespace).unwrap_or((slash, ""));
    (matches!(name, CODE_REVIEW | PLAN) || engine.config.settings.user_command(name).is_some())
        .then_some((name, argument.trim_start()))
}

pub(super) fn prepare(engine: &Engine, name: &str, argument: &str) -> Result<PreparedCommand> {
    match name {
        CODE_REVIEW => Invocation::code_review_command(argument).map(Into::into),
        PLAN => Ok(Invocation {
            prompt: argument.to_owned(),
            planning: Some(Planning::default()),
            ..Invocation::default()
        }
        .into()),
        name => engine.command(name, argument),
    }
}
