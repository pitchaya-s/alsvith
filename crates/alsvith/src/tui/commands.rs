use alsvith_local::config::Settings;

use alsvith_local::matching::fuzzy_score;

use super::{
    composer::Editor,
    suggestions::{Suggestion, Suggestions},
};

pub(super) struct Command<'a> {
    pub name: &'a str,
    pub label: &'a str,
    pub takes_argument: bool,
}

pub(super) fn catalog(settings: &Settings) -> Vec<Command<'_>> {
    let mut commands: Vec<_> = settings
        .ui
        .actions
        .iter()
        .filter(|(_, binding)| binding.enabled)
        .flat_map(|(name, binding)| {
            std::iter::once(name)
                .chain(&binding.aliases)
                .map(|name| Command {
                    name,
                    label: &binding.label,
                    takes_argument: binding.takes_argument,
                })
        })
        .collect();
    for (name, command) in settings
        .commands
        .iter()
        .filter(|(_, command)| command.enabled)
    {
        commands.extend(
            std::iter::once(name)
                .chain(&command.aliases)
                .map(|name| Command {
                    name,
                    label: command.description.as_deref().unwrap_or(&command.kind),
                    takes_argument: false,
                }),
        );
    }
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

    pub(super) fn menu<'a>(&self, settings: &'a Settings, query: &str) -> Option<CommandMenu<'a>> {
        let requested = match &self.0 {
            Some((active, selected)) if active == query => (*selected)?,
            _ => 0,
        };
        let mut matches: Vec<_> = catalog(settings)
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
