use alsvith_local::config::{Edit, Keys};
use alsvith_local::engine::Invocation;
use alsvith_local::session::Scheduling;
use alsvith_local::store::TranscriptPosition;
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::Position;

use crate::safe_text;

use super::{Controller, Modal, Page};
use crate::tui::{
    composer::Editor,
    dropped,
    keys::{self, Focus},
    picker::{Kind, QUERY_LIMIT, Selection},
    shell,
};

impl Controller {
    pub(crate) fn paste(&mut self, text: &str) {
        let clean = safe_text(&text.replace("\r\n", "\n").replace('\r', "\n"));
        if let Some(modal) = &mut self.modal {
            if let Modal::Organization(page) = modal {
                page.paste(&clean);
                return;
            }
            if let Modal::Question(page) = modal
                && !page.sending
                && let Some(form) = &mut page.form
            {
                form.insert(&clean);
            }
            return;
        }
        if self.page_has_focus() {
            if let Some(Page::Plan(page)) = self.page.as_mut() {
                page.paste(&clean);
                return;
            }
            if let Some(Page::Pick(picker)) = self.page.as_mut() {
                let line = clean.lines().next().unwrap_or("");
                let room = QUERY_LIMIT.saturating_sub(picker.query.text().len());
                let piece = &line[..line.floor_char_boundary(room.min(line.len()))];
                if !piece.is_empty() {
                    picker.query.insert(piece);
                    self.query_changed();
                }
            }
        } else {
            let session = self.session_mut();
            session.focus = Focus::Editor;
            if !self.attach_dropped(&clean) {
                let session = self.session_mut();
                let settings = &session.ui.paste;
                let (lines, placeholder) = (settings.collapse_lines, settings.placeholder.clone());
                session.editor.paste(&clean, lines.into(), &placeholder);
            }
            self.sync_suggestions();
        }
    }

    /// Attaches the files a paste names when it names only workspace files whose extension
    /// `ui.paste.attach_extensions` lists, as a terminal pastes files dropped on it.
    fn attach_dropped(&mut self, text: &str) -> bool {
        let session = self.session();
        let settings = &session.ui.paste;
        let Some(paths) = dropped::paths(text) else {
            return false;
        };
        let Some(root) = session
            .engine
            .workspace
            .as_deref()
            .and_then(|root| std::fs::canonicalize(root).ok())
        else {
            return false;
        };
        let mut inside = Vec::with_capacity(paths.len());
        for path in paths {
            let Ok(full) = std::fs::canonicalize(&path) else {
                return false;
            };
            match full.strip_prefix(&root) {
                Ok(relative) if full.is_file() && settings.attaches(&path) => {
                    inside.push(relative.to_path_buf());
                }
                _ => return false,
            }
        }
        for path in inside {
            let editor = &mut self.session_mut().editor;
            if editor
                .before_cursor()
                .chars()
                .next_back()
                .is_some_and(|last| !last.is_whitespace())
            {
                editor.insert(" ");
            }
            let end = editor.before_cursor().len();
            self.mention(end..end, path);
        }
        true
    }

    pub(crate) fn mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        if !self.mouse_enabled() {
            return None;
        }
        let position = Position::new(mouse.column, mouse.row);
        let click =
            mouse.modifiers.is_empty() && mouse.kind == MouseEventKind::Down(MouseButton::Left);
        if click
            && self.page.is_none()
            && self.modal.is_none()
            && let Some(view) = self.viewports()
            && let Some((_, target)) = view
                .inspector_tasks
                .iter()
                .find(|(area, _)| area.contains(position))
        {
            self.open_activity_task(*target, None);
            return Some(false);
        }
        if click
            && self.page.is_none()
            && self.modal.is_none()
            && let Some(view) = self.viewports()
            && let Some(shortcut) = view
                .shortcuts
                .iter()
                .find(|item| item.area.contains(position))
        {
            let name = shortcut.name.clone();
            self.focus_conversation(Focus::Editor);
            let quit = self.choose(Selection::Command(name), None);
            self.sync_suggestions();
            return Some(quit);
        }
        if let Some(view) = self.viewports()
            && let Some(dock) = view.dock
        {
            if dock.contains(position) {
                if click {
                    self.panel_focused = true;
                    return Some(false);
                }
                return self.panel_mouse(mouse);
            }
            let in_transcript = view
                .transcript
                .as_ref()
                .is_some_and(|pane| pane.contains(position));
            if click {
                let focus = if view.composer.is_some_and(|pane| pane.contains(position)) {
                    Focus::Editor
                } else if in_transcript {
                    Focus::Transcript
                } else {
                    return None;
                };
                self.focus_conversation(focus);
                return Some(false);
            }
            if !in_transcript {
                return None;
            }
        } else if self.page_has_focus() {
            // Only scrolling crosses the prompt boundary. Never dispatch a
            // conversation command or transfer focus while a decision is open.
            if matches!(
                mouse.kind,
                MouseEventKind::ScrollUp | MouseEventKind::ScrollDown
            ) && self
                .viewports()
                .and_then(|view| view.transcript.as_ref())
                .is_some_and(|pane| pane.contains(position))
            {
                let session = self.session();
                let chord = keys::mouse_chord(mouse)?;
                let binding = keys::binding(
                    &chord,
                    &session.ui.keys,
                    session.focus,
                    session.editor.normal,
                )?;
                let (direction, page) = Self::scroll_request(binding.action())?;
                self.scroll_transcript(direction, page);
                return Some(false);
            }
            return self.panel_mouse(mouse);
        }
        let chord = keys::mouse_chord(mouse)?;
        if matches!(mouse.kind, MouseEventKind::Down(MouseButton::Right)) {
            let session = self.session();
            let settings = &session.ui.keys;
            if keys::binding(&chord, settings, session.focus, session.editor.normal)
                .is_some_and(|binding| binding.action() == "transcript.copy")
            {
                return self.copy_at(mouse.column, mouse.row);
            }
        }
        let quit = self.bound_action(Some(&chord), false)?;
        self.sync_suggestions();
        Some(quit)
    }

    fn panel_mouse(&mut self, mouse: MouseEvent) -> Option<bool> {
        let chord = keys::mouse_chord(mouse)?;
        if self.modal.is_none() && matches!(self.page, Some(Page::Pick(_))) {
            self.picker_binding(&chord)
        } else {
            self.overlay_binding(&chord, None).then_some(false)
        }
    }

    pub(crate) fn key(&mut self, key: KeyEvent, width: u16, height: u16) -> bool {
        let quit = self.handle_key(key, width, height);
        self.sync_suggestions();
        quit
    }

    fn handle_key(&mut self, key: KeyEvent, width: u16, height: u16) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.modifiers == KeyModifiers::CONTROL && key.code == KeyCode::Char('c') {
            if self.cancel_restore() || self.dismiss_organization() {
                return false;
            }
            if let Some(task) = &self.session().task {
                task.cancel.cancel();
            } else if self.modal.is_some() {
                self.dismiss_modal();
            } else if self.page.is_some() {
                self.dismiss();
            } else if !self.leave_submap() {
                return self.request_quit();
            }
            return false;
        }
        if self.page_has_focus() {
            if matches!(self.modal, Some(Modal::Organization(_))) {
                self.organization_key(key, width, height);
                return false;
            }
            if matches!(self.modal, Some(Modal::Question(_))) {
                self.question_key(key, width, height);
                return false;
            }
            if self.modal.is_none() && matches!(self.page, Some(Page::Pick(_))) {
                return self.picker_key(key);
            }
            if self.modal.is_none() && matches!(self.page, Some(Page::Plan(_))) {
                let press = (key.kind == KeyEventKind::Press).then_some((width, height));
                self.plan_key(key, press, width);
                return false;
            }
            if let Some(chord) = keys::chord(key) {
                let press = (key.kind == KeyEventKind::Press).then_some((width, height));
                self.overlay_binding(&chord, press);
            }
            return false;
        }
        if ctrl && key.code == KeyCode::Char('d') {
            return self.request_quit();
        }
        if let Some(quit) = self.bound_action(keys::chord(key).as_deref(), key.code == KeyCode::Esc)
        {
            return quit;
        }
        let session = self.session();
        let editor_width = self
            .viewports()
            .and_then(|view| view.editor_width())
            .unwrap_or_else(|| {
                let available = width.saturating_sub(2);
                let limit = session.ui.reading_width;
                usize::from(available.min(limit.unwrap_or(available)).max(1))
            });
        if self.session().focus != Focus::Editor {
            if key.code == KeyCode::Esc {
                self.session_mut().focus = Focus::Editor;
            }
            return false;
        }
        self.editor_key(key, editor_width);
        false
    }

    fn bound_action(&mut self, chord: Option<&str>, escape: bool) -> Option<bool> {
        if let Some(quit) = self.submap_binding(chord, escape) {
            return Some(quit);
        }
        let chord = chord?;
        if self.suggestion_key(chord) {
            return Some(false);
        }
        let session = self.session();
        let action = keys::binding(
            chord,
            &session.ui.keys,
            session.focus,
            session.editor.normal,
        )?
        .to_owned();
        Some(self.action(action.action(), action.args(), ""))
    }

    pub(super) fn editor_key(&mut self, key: KeyEvent, width: usize) {
        let session = self.session_mut();
        let ui = &session.ui;
        edit_key(&mut session.editor, key, width, &ui.keys, ui.input == "vim");
    }

    pub(super) fn choose(
        &mut self,
        choice: Selection,
        completion: Option<std::ops::Range<usize>>,
    ) -> bool {
        match choice {
            Selection::Command(name)
                if completion.is_some()
                    || self
                        .session()
                        .engine
                        .config
                        .settings
                        .ui
                        .action_binding(&name)
                        .is_some_and(|binding| binding.takes_argument) =>
            {
                if let Some(range) = completion {
                    self.replace_command(range, &name);
                } else {
                    self.session_mut().editor.set(format!("/{name} "));
                }
            }
            Selection::Command(name) => return self.slash(&name, ""),
            Selection::Task(id) | Selection::Session(id) => self.open_session(id),
            Selection::Fork(sequence) => self.branch(Some(sequence)),
            Selection::Rewind {
                before,
                conversation,
                stage_prompt,
            } => self.open_restore(
                alsvith_local::workspace::RestoreTarget::Before {
                    before,
                    conversation,
                },
                stage_prompt,
            ),
            Selection::ActivityTask(task) => self.open_activity_task(task, None),
            Selection::ObserveTask(task) => self.open_session(task.session_id),
            Selection::Review(target) => self.open_review(target, None),
            Selection::Grant(grant) => self.inspect_grant(grant),
            Selection::Edit(edit) => self.open_saved_edit(edit),
            Selection::Checkpoint(id) => self.select_checkpoint(id),
            Selection::Conversation(target) => self.select_conversation(target),
            Selection::Question(target) => self.open_question(target),
            Selection::Plan(_) => return false,
            Selection::SearchResult { session, sequence } => {
                self.open_session_at(session, Some(sequence))
            }
            Selection::Message(sequence) => {
                // Up and Down then step from the message to its neighbors.
                self.session_mut().focus = Focus::Transcript;
                self.load_transcript(TranscriptPosition::Around(sequence));
            }
            Selection::RunQueue => self.start_queue(),
            Selection::RecoverRequest(receipt) => self.recover_turn(receipt),
            Selection::RetrySave => self.retry_admission(),
            Selection::Request(receipt) => self.inspect_request(&receipt),
            Selection::Draft(text) => {
                self.session_mut().editor.set(text);
                self.session_mut().focus = Focus::Editor;
            }
            Selection::Profile(profile) => self.select_profile(&profile),
            Selection::Agent { name, .. } => self.select_agent(&name),
            Selection::Policy(policy) => self.select_policy(&policy),
            Selection::Effort(level) => self.select_effort(level),
            Selection::Layout(name) => self.select_layout(name),
            Selection::Display(name) => self.select_display(name),
            Selection::Theme(name) => self.select_theme(name),
            Selection::Provider(id) => self.select_provider(&id),
            Selection::ConnectProvider => self.connect_provider(),
            Selection::Model { id, window } => self.select_model(&id, window),
            Selection::Workspace { path, share } => self.select_workspace(path, share),
            Selection::Tool(name) => self.inspect_tool(&name),
            Selection::McpServer(name) => self.inspect_mcp(&name),
            Selection::Skill {
                selector, enabled, ..
            } => {
                if enabled {
                    self.prepare_skill(&selector);
                } else {
                    self.set_notice("Open /skills and press Space to enable this skill".into());
                }
            }
            Selection::SkillGroup { name, enabled } => {
                if enabled {
                    self.prepare_skill(&format!("@{name}"));
                } else {
                    self.set_notice(format!("Open /skills and press Space to enable @{name}"));
                }
            }
            Selection::Attachment(path) => match completion {
                Some(range) => self.mention(range, path),
                None => self.attach(path),
            },
        }
        false
    }

    pub(super) fn complete(&mut self) -> bool {
        if self.accept_suggestion() {
            return true;
        }
        let editor = &self.session().editor;
        if let Some((range, query)) = editor.slash_word() {
            self.open_picker(Kind::Commands, query.to_owned(), Some(range), None, None);
            return true;
        }
        let Some((range, word)) = editor.completion_word() else {
            return false;
        };
        let query = word[1..].to_owned();
        self.open_picker(Kind::Files, query, Some(range), None, None);
        true
    }

    pub(super) fn submit_editor(&mut self, scheduling: Scheduling) -> bool {
        if !self.settings_ready()
            || self.session().editor.text().trim().is_empty()
            || self.complete_command_suggestion(true)
            || self.complete_mention()
        {
            return false;
        }
        let text = self.session_mut().editor.take();
        let settings = self.session().engine.config.settings.ui.shell.clone();
        if let Some(command) = shell::command(&settings, &text) {
            // A bare prefix stays in the draft, and a command can be recalled like a prompt.
            let editor = &mut self.session_mut().editor;
            if command.is_empty() {
                editor.set(text.clone());
            } else {
                editor.remember(&text);
            }
            self.run_shell(command);
            return false;
        }
        if let Some(slash) = text.strip_prefix('/') {
            let (name, args) = slash.split_once(char::is_whitespace).unwrap_or((slash, ""));
            return self.slash(name, args.trim_start());
        }
        self.queue_or_start(Invocation {
            prompt: text,
            scheduling,
            ..Invocation::default()
        });
        false
    }
}

/// Applies a key to a text field: the edit that `ui.keys.editing` binds to it, or the character
/// it types. `vim` says whether the field has the Vim-style normal mode, whose keys come from
/// `ui.keys.editing_normal`.
pub(super) fn edit_key(editor: &mut Editor, key: KeyEvent, width: usize, keys: &Keys, vim: bool) {
    let normal = vim && editor.normal;
    let bindings = if normal {
        &keys.editing_normal
    } else {
        &keys.editing
    };
    let bound = keys::editing_chord(key).and_then(|chord| bindings.get(&chord).copied());
    let Some(edit) = bound else {
        let modified = key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if let KeyCode::Char(ch) = key.code
            && !normal
            && !modified
            && !ch.is_control()
        {
            editor.insert(&safe_text(ch.encode_utf8(&mut [0; 4])));
        }
        return;
    };
    match edit {
        Edit::None => {}
        Edit::Left => editor.left(),
        Edit::Right => editor.right(),
        Edit::Up => {
            if !editor.vertical(-1, width) {
                editor.history_previous();
            }
        }
        Edit::Down => {
            if !editor.vertical(1, width) {
                editor.history_next();
            }
        }
        Edit::WordLeft => editor.word_left(),
        Edit::WordRight => editor.word_right(),
        Edit::LineStart => editor.home(),
        Edit::LineEnd => editor.end(),
        Edit::DeleteLeft => editor.backspace(),
        Edit::DeleteRight => editor.delete(),
        Edit::DeleteWordLeft => editor.delete_word_left(),
        Edit::DeleteWordRight => editor.delete_word_right(),
        Edit::DeleteToWhitespace => editor.delete_to_whitespace(),
        Edit::DeleteToLineStart => editor.delete_to_line_start(),
        Edit::DeleteToLineEnd => editor.delete_to_line_end(),
        Edit::Undo => editor.undo(),
        Edit::NormalMode => editor.normal = vim,
        Edit::InsertMode => editor.normal = false,
        Edit::Append => {
            editor.right();
            editor.normal = false;
        }
        Edit::StartCommand => {
            editor.normal = false;
            editor.insert("/");
        }
    }
}

#[cfg(test)]
mod tests {
    use alsvith_local::config::Settings;

    use super::*;

    fn press(editor: &mut Editor, keys: &Keys, vim: bool, code: KeyCode, modifiers: KeyModifiers) {
        edit_key(editor, KeyEvent::new(code, modifiers), 80, keys, vim);
    }

    #[test]
    fn editing_keys_follow_the_configured_keymaps() {
        let mut keys = Settings::bundled_defaults().unwrap().ui.keys;
        let mut editor = Editor::default();
        editor.insert("alpha beta");
        press(
            &mut editor,
            &keys,
            false,
            KeyCode::Char('w'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(editor.text(), "alpha ");
        press(
            &mut editor,
            &keys,
            false,
            KeyCode::Char('B'),
            KeyModifiers::SHIFT,
        );
        assert_eq!(editor.text(), "alpha B");

        keys.editing.insert("ctrl+w".into(), Edit::None);
        keys.editing
            .insert("ctrl+o".into(), Edit::DeleteToLineStart);
        press(
            &mut editor,
            &keys,
            false,
            KeyCode::Char('w'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(editor.text(), "alpha B");
        press(
            &mut editor,
            &keys,
            false,
            KeyCode::Char('o'),
            KeyModifiers::CONTROL,
        );
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn normal_mode_keys_apply_only_to_a_vim_field() {
        let keys = Settings::bundled_defaults().unwrap().ui.keys;
        let mut editor = Editor::default();
        editor.insert("ab");
        press(&mut editor, &keys, false, KeyCode::Esc, KeyModifiers::NONE);
        assert!(!editor.normal);
        press(&mut editor, &keys, true, KeyCode::Esc, KeyModifiers::NONE);
        assert!(editor.normal);

        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('0'),
            KeyModifiers::NONE,
        );
        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('x'),
            KeyModifiers::NONE,
        );
        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('q'),
            KeyModifiers::NONE,
        );
        assert_eq!(editor.text(), "b");
        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('$'),
            KeyModifiers::SHIFT,
        );
        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('i'),
            KeyModifiers::NONE,
        );
        press(
            &mut editor,
            &keys,
            true,
            KeyCode::Char('c'),
            KeyModifiers::NONE,
        );
        assert_eq!(editor.text(), "bc");
        assert!(!editor.normal);
    }
}
