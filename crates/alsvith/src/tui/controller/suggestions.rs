use std::{ops::Range, path::PathBuf, time::Duration};

use alsvith_local::matching::fuzzy_score;
use tokio_util::sync::CancellationToken;

use super::{Controller, Update};
use crate::{
    safe_text,
    tui::{
        commands::CommandMenu,
        keys::Focus,
        suggestions::{Mentioned, Suggestions},
    },
};

/// The most MCP resources the mention menu lists for one query.
const MAX_RESOURCE_ROWS: usize = 50;

impl Controller {
    fn suggestions_allowed(&self) -> bool {
        let session = self.session();
        let settings = &session.engine.config.settings;
        !self.page_has_focus()
            && self.submap_label().is_none()
            && session.focus == Focus::Editor
            && !session.editor.normal
            && settings.ui.presentation.command_suggestions.enabled
    }

    pub(super) fn command_menu(&self) -> Option<CommandMenu<'_>> {
        if !self.suggestions_allowed() {
            return None;
        }
        let session = self.session();
        let (_, query) = session.editor.slash_word()?;
        session.command_cursor.menu(
            &session.engine.config.settings,
            session.engine.mcp_prompts(),
            session.engine.prompt_files(),
            query,
        )
    }

    /// The menu under the draft: slash commands, or workspace paths and MCP resources for an
    /// `@` word.
    pub(super) fn suggestions(&self) -> Option<Suggestions<'_>> {
        if let Some(menu) = self.command_menu() {
            return Some(menu.suggestions());
        }
        self.mention_query()?;
        self.session().mentions.menu()
    }

    fn mention_query(&self) -> Option<&str> {
        let session = self.session();
        let offers_resources = session.engine.config.settings.ui.mentions.mcp_resources
            && !session.engine.mcp_resources().is_empty();
        if !self.suggestions_allowed() || (session.engine.workspace.is_none() && !offers_resources)
        {
            return None;
        }
        session.editor.completion_word().map(|(_, word)| &word[1..])
    }

    /// The MCP resources whose mention matches `query`, best first.
    fn resource_rows(&self, query: &str) -> Vec<Mentioned> {
        let engine = &self.session().engine;
        if !engine.config.settings.ui.mentions.mcp_resources {
            return Vec::new();
        }
        let mut matches: Vec<_> = engine
            .mcp_resources()
            .iter()
            .filter_map(|entry| Some((fuzzy_score(&entry.mention, query)?, entry)))
            .collect();
        matches.sort_by(|(left, a), (right, b)| left.cmp(right).then(a.mention.cmp(&b.mention)));
        matches
            .into_iter()
            .take(MAX_RESOURCE_ROWS)
            .map(|(_, entry)| Mentioned::Resource {
                mention: entry.mention.clone(),
                label: if entry.resource.description.is_empty() {
                    entry.resource.uri.clone()
                } else {
                    entry.resource.description.clone()
                },
            })
            .collect()
    }

    /// Bring both menus in step with the draft after it or the focus changed.
    pub(super) fn sync_suggestions(&mut self) {
        let session = self.session_mut();
        session.command_cursor.sync(&session.editor);
        match self.mention_query().map(str::to_owned) {
            Some(query) if self.session().mentions.query() != Some(&query) => {
                self.search_mentions(query);
            }
            Some(_) => {}
            None => self.session_mut().mentions.clear(),
        }
    }

    fn search_mentions(&mut self, query: String) {
        let request = self.session_mut().mentions.next_request();
        let session = self.current;
        let engine = self.session().engine.clone();
        let tx = self.tx.settled.clone();
        let wanted = query.clone();
        let resources = self.resource_rows(&query);
        let job = tokio::spawn(async move {
            let cancel = CancellationToken::new();
            let _cancel_on_drop = cancel.clone().drop_guard();
            if !wanted.is_empty() {
                // Wait for a pause in typing before walking the workspace.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            let found = engine.workspace_sources(wanted, cancel).await;
            // Resources stay listed when the workspace cannot be searched.
            let rows = match found {
                Ok(found) => Ok(resources
                    .into_iter()
                    .chain(found.paths.into_iter().map(Mentioned::Path))
                    .collect()),
                Err(_) if !resources.is_empty() => Ok(resources),
                Err(error) => Err(error),
            };
            let _ = tx.send(Update::Mentions(session, request, rows));
        });
        self.session_mut().mentions.begin(query, job.abort_handle());
    }

    pub(super) fn mentions_loaded(
        &mut self,
        session: uuid::Uuid,
        request: u64,
        result: anyhow::Result<Vec<Mentioned>>,
    ) -> bool {
        let Some(view) = self.sessions.get_mut(&session) else {
            return false;
        };
        match result {
            Ok(paths) => view.mentions.loaded(request, paths),
            Err(error) => {
                let shown = view.mentions.loaded(request, Vec::new());
                if shown {
                    view.notice = safe_text(&format!("{error:#}"));
                }
                shown
            }
        }
    }

    pub(super) fn suggestion_key(&mut self, chord: &str) -> bool {
        let ui = &self.session().engine.config.settings.ui;
        let Some(action) = ui.keys.suggestions.get(chord).map(String::as_str) else {
            return false;
        };
        let Some((rows, current)) = self
            .suggestions()
            .map(|menu| (menu.rows.len(), menu.selected))
        else {
            return false;
        };
        let page = ui.presentation.command_suggestions.max_rows as isize;
        let step = match action {
            "suggestions.previous" => Some(-1),
            "suggestions.next" => Some(1),
            "suggestions.page_previous" => Some(-page),
            "suggestions.page_next" => Some(page),
            "suggestions.dismiss" => None,
            "suggestions.accept" => return self.accept_suggestion(),
            _ => return false,
        };
        let selected = step.map(|step| {
            current
                .saturating_add_signed(step)
                .min(rows.saturating_sub(1))
        });
        let session = self.session_mut();
        if let Some((_, query)) = session.editor.slash_word() {
            session.command_cursor.set(query, selected);
        } else {
            session.mentions.select(selected);
        }
        true
    }

    /// Put the highlighted row into the draft. Reports whether a menu was open.
    pub(super) fn accept_suggestion(&mut self) -> bool {
        self.complete_command_suggestion(false) || self.complete_mention()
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

    pub(super) fn complete_mention(&mut self) -> bool {
        if self.mention_query().is_none() {
            return false;
        }
        let session = self.session();
        let Some(selected) = session.mentions.selected().cloned() else {
            return false;
        };
        let Some((range, _)) = session.editor.completion_word() else {
            return false;
        };
        match selected {
            Mentioned::Path(path) => self.mention(range, path),
            Mentioned::Resource { mention, .. } => {
                // The resource's text takes the place of the word once it arrives.
                self.session_mut().editor.replace(range, "");
                self.session_mut().mentions.clear();
                self.read_mcp_resource(mention);
            }
        }
        true
    }

    /// Name `path` in the draft in place of `range` and attach it to the next turn.
    pub(super) fn mention(&mut self, range: Range<usize>, path: PathBuf) {
        let name = safe_text(&format!("{} ", path.display()));
        self.session_mut().editor.replace(range, &name);
        self.attach(path);
    }
}
