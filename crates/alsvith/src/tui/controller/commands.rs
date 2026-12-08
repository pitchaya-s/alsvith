use std::ops::Range;

use super::Controller;
use crate::tui::{commands::CommandMenu, keys::Focus};

impl Controller {
    pub(super) fn command_menu(&self) -> Option<CommandMenu<'_>> {
        let session = self.session();
        let settings = &session.engine.config.settings;
        if self.page_has_focus()
            || self.submap_label().is_some()
            || session.focus != Focus::Editor
            || session.editor.normal
            || !settings.ui.presentation.command_suggestions.enabled
        {
            return None;
        }
        let (_, query) = session.editor.slash_word()?;
        session.command_cursor.menu(settings, query)
    }

    pub(super) fn command_menu_key(&mut self, chord: &str) -> bool {
        let session = self.session();
        let ui = &session.engine.config.settings.ui;
        let Some(action) = ui.keys.suggestions.get(chord).map(String::as_str) else {
            return false;
        };
        let Some(menu) = self.command_menu() else {
            return false;
        };
        let page = ui.presentation.command_suggestions.max_rows as isize;
        let step = match action {
            "suggestions.previous" => Some(-1),
            "suggestions.next" => Some(1),
            "suggestions.page_previous" => Some(-page),
            "suggestions.page_next" => Some(page),
            "suggestions.dismiss" => None,
            _ => return false,
        };
        let selected = step.map(|step| {
            menu.selected
                .saturating_add_signed(step)
                .min(menu.rows.len().saturating_sub(1))
        });
        let session = self.session_mut();
        if let Some((_, query)) = session.editor.slash_word() {
            session.command_cursor.set(query, selected);
        }
        true
    }

    pub(super) fn complete_command_suggestion(&mut self, submit: bool) -> bool {
        let Some(menu) = self.command_menu() else {
            return false;
        };
        let Some(command) = menu.rows.get(menu.selected) else {
            return true;
        };
        let editor = &self.session().editor;
        let Some((range, _)) = editor.slash_word() else {
            return false;
        };
        let token = &editor.text()[1..range.end];
        let arguments = &editor.text()[range.end..];
        if submit
            && token == command.name
            && (!command.takes_argument || !arguments.trim().is_empty())
        {
            // Let submit_editor dispatch the exact command with its existing arguments.
            return false;
        }
        let name = command.name.to_owned();
        self.replace_command(range, &name);
        true
    }

    pub(super) fn replace_command(&mut self, range: Range<usize>, name: &str) {
        let editor = &mut self.session_mut().editor;
        if range.end == editor.text().len() {
            editor.replace(range, &format!("/{name} "));
        } else {
            editor.replace(range, &format!("/{name}"));
            editor.right();
        }
    }
}
