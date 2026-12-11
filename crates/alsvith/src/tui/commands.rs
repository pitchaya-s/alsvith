use alsvith_local::{
    config::{PromptFile, Settings},
    mcp::PromptCommand,
};

use alsvith_local::matching::fuzzy_score;

use super::{
    composer::Editor,
    keys::key_for_command,
    suggestions::{Suggestion, Suggestions},
};

pub(super) struct Command<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub takes_argument: bool,
    /// The key that runs the same command from the composer, when one is bound.
    pub key: Option<String>,
}

/// The slash commands: terminal actions, configured commands, the prompts of connected MCP
/// servers, and Markdown prompt files.
pub(super) fn catalog<'a>(
    settings: &'a Settings,
    prompts: &'a [PromptCommand],
    files: &'a [PromptFile],
) -> Vec<Command<'a>> {
    let mut commands: Vec<_> = settings
        .ui
        .actions
        .iter()
        .filter(|(_, binding)| binding.enabled)
        .flat_map(|(name, binding)| {
            let key = key_for_command(&settings.ui.keys, &binding.action, binding.args.as_ref());
            std::iter::once(name)
                .chain(&binding.aliases)
                .map(move |name| Command {
                    name,
                    label: &binding.label,
                    takes_argument: binding.takes_argument,
                    key: key.clone(),
                })
        })
        .collect();
    for (name, command) in settings
        .commands
        .iter()
        .filter(|(_, command)| command.enabled)
    {
        let key = key_for_command(&settings.ui.keys, &format!("command.{name}"), None);
        commands.extend(
            std::iter::once(name)
                .chain(&command.aliases)
                .map(|name| Command {
                    name,
                    label: command.description.as_deref().unwrap_or(&command.kind),
                    takes_argument: false,
                    key: key.clone(),
                }),
        );
    }
    commands.extend(prompts.iter().map(|entry| Command {
        name: &entry.command,
        label: &entry.label,
        takes_argument: !entry.prompt.arguments.is_empty(),
        key: None,
    }));
    // MCP prompts are named `SERVER:PROMPT`, so a file name never meets one.
    commands.extend(files.iter().map(|file| Command {
        name: &file.name,
        label: &file.description,
        takes_argument: true,
        key: None,
    }));
    commands.sort_unstable_by_key(|command| command.name);
    commands
}

#[derive(Default)]
// Store the query with its selection. A missing selection dismisses that query.
pub(super) struct CommandCursor(Option<(String, Option<usize>)>);

impl CommandCursor {
    pub(super) fn sync(&mut self, editor: &Editor) {
        if let Some((query, _)) = &self.0
            && editor
                .slash_word()
                .is_none_or(|(_, current)| current != query)
        {
            self.0 = None;
        }
    }

    pub(super) fn set(&mut self, query: &str, selected: Option<usize>) {
        self.0 = Some((query.to_owned(), selected));
    }

    pub(super) fn menu<'a>(
        &self,
        settings: &'a Settings,
        prompts: &'a [PromptCommand],
        files: &'a [PromptFile],
        query: &str,
    ) -> Option<CommandMenu<'a>> {
        let requested = match &self.0 {
            Some((active, selected)) if active == query => (*selected)?,
            _ => 0,
        };
        let mut matches: Vec<_> = catalog(settings, prompts, files)
            .into_iter()
            .filter_map(|command| fuzzy_score(command.name, query).map(|score| (score, command)))
            .collect();
        matches.sort_by_key(|(score, command)| (command.name != query, *score));
        let selected = requested.min(matches.len().saturating_sub(1));
        Some(CommandMenu {
            rows: matches.into_iter().map(|(_, command)| command).collect(),
            selected,
        })
    }
}

pub(super) struct CommandMenu<'a> {
    pub rows: Vec<Command<'a>>,
    pub selected: usize,
}

impl<'a> CommandMenu<'a> {
    pub(super) fn suggestions(&self) -> Suggestions<'a> {
        Suggestions {
            rows: self
                .rows
                .iter()
                .map(|command| Suggestion {
                    text: format!("/{}", command.name).into(),
                    label: command.label,
                })
                .collect(),
            selected: self.selected,
        }
    }
}

#[cfg(test)]
mod tests {
    use alsvith_local::config::LoadedConfig;

    use super::*;

    #[test]
    fn a_command_carries_the_key_that_runs_it_with_the_same_arguments() {
        let file = tempfile::Builder::new().suffix(".lua").tempfile().unwrap();
        std::fs::write(
            file.path(),
            r#"return {
  commands = { brief = { kind = "prompt", prompt = "Write a brief.", aliases = { "short" } } },
  ui = { keys = { global = {
    ["ctrl+b"] = "command.brief",
    ["alt+a"] = { action = "sessions.open", args = { archive = "archived" } },
  } } },
}"#,
        )
        .unwrap();
        let settings = LoadedConfig::load(file.path().to_owned()).unwrap().settings;
        let commands = catalog(&settings, &[], &[]);
        let key = |name: &str| {
            let command = commands.iter().find(|command| command.name == name);
            command.unwrap().key.as_deref()
        };
        assert_eq!(key("commands"), Some("F1"));
        assert_eq!(key("help"), Some("F1"));
        assert_eq!(key("brief"), Some("Ctrl+B"));
        assert_eq!(key("short"), Some("Ctrl+B"));
        // The same action with other arguments is a different command.
        assert_eq!(key("archives"), Some("Alt+A"));
        assert_ne!(key("sessions"), Some("Alt+A"));
        assert_eq!(key("init"), None);
    }
}
