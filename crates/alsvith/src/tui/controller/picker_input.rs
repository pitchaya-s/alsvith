use alsvith_local::config::{ActionArgs, ExtensionSection};
use alsvith_local::session::RequestStatus;
use alsvith_protocol::GrantState;
use crossterm::event::{KeyCode, KeyEvent};

use super::{Controller, Page};
use crate::tui::{
    keys,
    picker::{Kind, QUERY_LIMIT, Selection},
};

impl Controller {
    pub(super) fn picker_binding(&mut self, chord: &str) -> Option<bool> {
        let Some(Page::Pick(picker)) = &self.page else {
            return None;
        };
        let keys = &self.session().engine.config.settings.ui.keys;
        let binding = keys::picker_binding(chord, keys, picker.kind.context())?;
        if binding.action() == "none" {
            return None;
        }
        let binding = binding.clone();
        Some(self.action(binding.action(), binding.args(), ""))
    }

    pub(super) fn picker_key(&mut self, key: KeyEvent) -> bool {
        if let Some(chord) = keys::chord(key)
            && let Some(quit) = self.picker_binding(&chord)
        {
            return quit;
        }
        let keys = &self.sessions[&self.current].ui.keys;
        if let Some(Page::Pick(picker)) = &mut self.page {
            let prior = picker.query.text().to_owned();
            let edit = keys::editing_chord(key).and_then(|chord| keys.editing.get(&chord));
            if let KeyCode::Char(ch) = key.code
                && edit.is_none()
                && prior.len() + ch.len_utf8() > QUERY_LIMIT
            {
                return false;
            }
            super::input::edit_key(&mut picker.query, key, QUERY_LIMIT, keys, false);
            if prior != picker.query.text() {
                self.query_changed();
            }
        }
        false
    }

    pub(super) fn picker_action(&mut self, action: &str, args: &ActionArgs) -> bool {
        if self.modal.is_some()
            || (self.page.is_some() && !self.page_has_focus() && action != "picker.move")
        {
            return false;
        }
        let Some(Page::Pick(picker)) = &mut self.page else {
            self.set_notice("Open a picker first".into());
            return false;
        };
        picker.notice = None;
        match action {
            "picker.move" => picker.step(args.step_delta()),
            "picker.dismiss" => self.dismiss(),
            "picker.accept" if picker.loading => {
                if matches!(
                    picker.kind,
                    Kind::Sessions { .. } | Kind::Files | Kind::Find
                ) {
                    picker.accept_after_load = true;
                }
            }
            "picker.accept" => {
                if let Some(choice) = picker.chosen().map(|choice| choice.select.clone()) {
                    let completion = picker.completion.clone();
                    let choice = match choice {
                        Selection::Task(id) if id == self.current => self
                            .local_activity_target()
                            .map_or(Selection::Task(id), Selection::ActivityTask),
                        choice => choice,
                    };
                    if matches!(
                        choice,
                        Selection::Question(_)
                            | Selection::Edit(_)
                            | Selection::Rewind { .. }
                            | Selection::Checkpoint(_)
                            | Selection::Conversation(_)
                    ) {
                        return self.choose(choice, completion);
                    }
                    if matches!(
                        choice,
                        Selection::ActivityTask(_) | Selection::Review(_) | Selection::Plan(_)
                    ) {
                        let Some(Page::Pick(back)) = self.page.take() else {
                            return false;
                        };
                        match choice {
                            Selection::ActivityTask(task) => {
                                self.open_activity_task(task, Some(back))
                            }
                            Selection::Review(target) => self.open_review(target, Some(back)),
                            Selection::Plan(id) => self.open_plan(id, back),
                            _ => unreachable!(),
                        }
                        return false;
                    }
                    self.dismiss();
                    return self.choose(choice, completion);
                }
            }
            "picker.clear_query" => {
                if !picker.query.text().is_empty() {
                    picker.query.set(String::new());
                    self.query_changed();
                }
            }
            "picker.organize" if !picker.loading => {
                let id = match picker.chosen().map(|choice| &choice.select) {
                    Some(Selection::Session(id) | Selection::SearchResult { session: id, .. }) => {
                        *id
                    }
                    _ => return false,
                };
                self.open_organization(id);
            }
            "picker.delete_query_char" => {
                if !picker.query.before_cursor().is_empty() {
                    picker.query.backspace();
                    self.query_changed();
                }
            }
            "picker.toggle" if !picker.loading => {
                if let Kind::Checkpoints { prune } = &mut picker.kind {
                    *prune = !*prune;
                    return false;
                }
                match picker.chosen().map(|choice| choice.select.clone()) {
                    Some(Selection::SkillGroup { name, enabled }) => {
                        self.set_skill_group(&name, !enabled)
                    }
                    Some(Selection::Skill { path, enabled, .. }) => {
                        self.set_skill_file(path, !enabled)
                    }
                    Some(Selection::McpServer(id)) => self.toggle_mcp(&id),
                    Some(Selection::Tool(name)) => self.toggle_tool(&name),
                    _ => {}
                }
            }
            "picker.cancel" => match picker.chosen().map(|choice| &choice.select) {
                Some(Selection::ActivityTask(task)) => {
                    let task = *task;
                    self.cancel_activity(self.current, task);
                }
                Some(Selection::ObserveTask(task)) => {
                    let task = *task;
                    self.cancel_activity(task.session_id, task);
                }
                Some(Selection::Task(id)) => {
                    if let Some(task) = self.sessions.get(id).and_then(|view| view.task.as_ref()) {
                        task.cancel.cancel();
                    }
                }
                Some(Selection::Request(receipt)) if receipt.status == RequestStatus::Queued => {
                    let request = receipt.request_id;
                    self.withdraw_request(request);
                }
                Some(Selection::Grant(grant))
                    if !picker.loading && grant.state == GrantState::Active =>
                {
                    let id = grant.id;
                    self.revoke_grant(id);
                }
                _ => {}
            },
            "picker.reconnect" if picker.kind == Kind::Mcp => self.reconnect_mcp(),
            "picker.edit" if picker.kind == Kind::Mcp => {
                self.edit_extensions(ExtensionSection::Mcp)
            }
            "picker.edit" if picker.kind == Kind::Skills => {
                self.edit_extensions(ExtensionSection::Skills)
            }
            _ => {}
        }
        false
    }
}
