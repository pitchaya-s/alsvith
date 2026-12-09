use crate::{
    safe_text,
    tui::{
        keys::Focus,
        picker::{Kind, Selection},
        view::{self, Overlay, PickerRow, View},
    },
};

use super::{Controller, Modal, Page};

impl Controller {
    pub(crate) fn paint(&mut self, frame: &mut ratatui::Frame<'_>) {
        let session = self.session();
        let session_id = session.id;
        let engine = &session.engine;
        let settings = &engine.config.settings.ui;
        let theme_name = self.painted_theme();
        let submap = self.submap_label();
        let scope = match engine.workspace.as_deref() {
            Some(_) if engine.workspace_shared && engine.process_available => {
                "Workspace enabled · sandbox available"
            }
            Some(_) if engine.workspace_shared => "Workspace enabled",
            Some(_) => "Workspace sharing off",
            None => "No workspace selected",
        };
        let transcript = session.timeline();
        let welcome = &settings.presentation.welcome;
        let welcome_commands = (welcome.enabled && !session.opened && transcript.last().is_none())
            .then(|| {
                welcome
                    .commands
                    .iter()
                    .map(String::as_str)
                    .filter(|name| {
                        settings.action_binding(name).map_or_else(
                            || engine.config.settings.user_command(name).is_some(),
                            |binding| !binding.takes_argument || session.editor.text().is_empty(),
                        )
                    })
                    .collect::<Vec<_>>()
            });
        let status = self.status_line();
        let suggestions = self.suggestions();
        let needs_input = session.has_reviews() || session.has_questions();
        let mut hints = if !needs_input {
            self.submap_hint()
                .unwrap_or_else(|| Self::conversation_hints(session, suggestions.is_some()))
        } else {
            Self::conversation_hints(session, false)
        };
        let panel_switch = self.panel_focus_key();
        if !self.page_has_focus()
            && !needs_input
            && let Some(key) = &panel_switch
        {
            if !hints.is_empty() {
                hints.push_str(" · ");
            }
            hints.push_str(&format!("{key} focus panel"));
        }
        let page = self.page.as_ref().filter(|_| self.modal.is_none());
        let plan_recipient = matches!(page, Some(Page::Plan(_))).then(|| {
            safe_text(&format!(
                "{} · {} · {}",
                engine.agent_name(),
                engine.model.model_name(),
                engine.config.policy_label(engine.policy_id.as_deref())
            ))
        });
        let choices = match page {
            Some(Page::Pick(picker)) => picker
                .filtered()
                .into_iter()
                .map(|choice| PickerRow {
                    primary: safe_text(&choice.primary),
                    detail: safe_text(&choice.detail),
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let picker_hint = match page {
            Some(Page::Pick(picker)) => picker.hint(&session.engine.config.settings.ui.keys),
            _ => String::new(),
        };
        let overlay = match &self.modal {
            Some(Modal::Review(review)) => Some(review.overlay()),
            Some(Modal::Question(question)) => Some(question.overlay(engine.model.label())),
            Some(Modal::Restore(restore)) => Some(restore.overlay()),
            Some(Modal::Organization(organization)) => Some(organization.overlay()),
            None => match page {
                Some(Page::Pick(picker)) => Some(Overlay::Picker {
                    title: picker.title(),
                    query_label: if picker.kind == Kind::Workspaces {
                        "Path"
                    } else {
                        "Search"
                    },
                    empty_text: match picker.kind {
                        Kind::Skills if picker.query.is_empty() => {
                            "No skills found. Select a workspace or install a skill from a file."
                        }
                        Kind::Mcp if picker.query.is_empty() => {
                            "No MCP servers configured. Add mcp entries in Lua."
                        }
                        Kind::Policies if picker.query.is_empty() => {
                            "No named policies configured. Add policies in Lua."
                        }
                        Kind::Reviews if picker.query.is_empty() => "No pending approvals",
                        Kind::Grants if picker.query.is_empty() => {
                            "No saved approvals in this conversation"
                        }
                        Kind::Edits if picker.query.is_empty() => {
                            "No saved edits in this conversation"
                        }
                        Kind::Checkpoints { .. } if picker.query.is_empty() => {
                            "No checkpoints in this workspace"
                        }
                        Kind::Forks if picker.query.is_empty() => "No settled turns to fork from",
                        Kind::Rewinds { .. } if picker.query.is_empty() => {
                            "No saved workspace edits to rewind"
                        }
                        Kind::Timeline { .. } if picker.query.is_empty() => {
                            "No earlier conversation entries"
                        }
                        Kind::Branches if picker.query.is_empty() => "No saved conversation",
                        Kind::Questions if picker.query.is_empty() => "No pending questions",
                        Kind::Plans if picker.query.is_empty() => "No saved plans · /plan MESSAGE",
                        Kind::Find if picker.query.trim().is_empty() => "Type words from a message",
                        Kind::Find => "No message in this conversation has these words",
                        _ => "No matching entries",
                    },
                    query: &picker.query,
                    rows: &choices,
                    selected: picker.selected,
                    loading: picker.loading,
                    notice: picker.notice.as_deref(),
                    hint: &picker_hint,
                    placement: picker.placement,
                    name_share: settings.picker.name_share,
                }),
                Some(Page::TaskDetail(task)) => Some(task.overlay()),
                Some(Page::Plan(page)) => {
                    Some(page.overlay(plan_recipient.as_deref().unwrap_or_default()))
                }
                Some(Page::Detail {
                    title,
                    body,
                    scroll,
                    diff,
                }) => Some(Overlay::Detail {
                    title,
                    body,
                    scroll: *scroll,
                    diff: *diff,
                    dockable: true,
                }),
                None => None,
            },
        };
        let view = View {
            title: &session.name,
            metadata: scope,
            editor: &session.editor,
            submap,
            editor_focused: session.focus == Focus::Editor,
            transcript,
            stream: if session.is_archived() {
                ""
            } else {
                &session.stream
            },
            reasoning_stream: if session.is_archived() {
                ""
            } else {
                &session.reasoning_stream
            },
            review_pending: session.has_reviews(),
            question_pending: session.has_questions(),
            attachments: session
                .source_paths
                .iter()
                .filter_map(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .chain(session.pictures.iter().map(|picture| picture.name.clone()))
                .collect(),
            status,
            hints: &hints,
            settings,
            layout: session
                .layout_override
                .as_deref()
                .filter(|name| settings.has_layout(name)),
            theme_name,
            theme: engine.config.settings.themes.get(theme_name),
            suggestions: suggestions.as_ref(),
            welcome_commands: welcome_commands.as_deref(),
            clipboard_toast: self.clipboard_toast_until.is_some(),
            panel_focused: self.page_has_focus(),
            panel_switch: panel_switch.as_deref(),
            overlay,
        };
        let window_title = view::window_title(&view);
        let rendered = view::render(frame, &view);
        self.window_title = window_title;
        self.painted_review = match (&self.modal, rendered.overlay_scroll.is_some()) {
            (Some(Modal::Review(review)), true) if review.proposal.is_some() => {
                Some(super::PaintedReview::Tool(review.target))
            }
            (Some(Modal::Restore(restore)), true) if restore.ready() => {
                Some(super::PaintedReview::Restore(restore.request))
            }
            _ => None,
        };
        self.painted_question = match (&self.modal, rendered.question) {
            (Some(Modal::Question(page)), Some(view)) => Some((page.target, view)),
            _ => None,
        };
        self.painted_plan = match (&self.page, self.modal.is_none() && rendered.plan_ready) {
            (Some(Page::Plan(page)), true) => Some(page.id()),
            _ => None,
        };
        self.painted_task = match &self.page {
            Some(Page::Pick(picker)) if rendered.picker_selected => {
                match picker.chosen().map(|choice| &choice.select) {
                    Some(Selection::ActivityTask(task) | Selection::ObserveTask(task)) => {
                        Some(*task)
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        self.viewports = Some((session_id, rendered.viewports));
        if let Some(position) = rendered.overlay_scroll
            && let Some(scroll) = self.overlay_scroll_mut()
        {
            *scroll = position;
        }
    }

    fn status_line(&self) -> [String; 3] {
        let session = self.session();
        let engine = &session.engine;
        let settings = &engine.config.settings.ui;
        let submap = self.submap_label();
        let pending = session
            .activity
            .as_ref()
            .map_or(0, |activity| activity.reviews.len());
        let tracked = session.activity.as_ref().map_or(0, |activity| {
            activity
                .active()
                .filter(|task| session.task.is_none() || task.receipt.session_id != session.id)
                .count()
        });
        let count = usize::from(session.task.is_some()) + tracked;
        let tasks = format!(
            "{count} active{pending_info}",
            pending_info = if pending == 0 {
                String::new()
            } else {
                let noun = if pending == 1 {
                    "approval"
                } else {
                    "approvals"
                };
                format!(" · {pending} {noun}")
            }
        );
        [
            &settings.status.left,
            &settings.status.center,
            &settings.status.right,
        ]
        .map(|list| {
            list.iter()
                .filter_map(|name| match name.as_str() {
                    "archive" => session.archived.then(|| "Archived".into()),
                    "imported" => session.imported.then(|| "Imported history".into()),
                    "workspace" => Some(
                        engine
                            .workspace
                            .as_deref()
                            .and_then(|value| std::path::Path::new(value).file_name())
                            .and_then(|value| value.to_str())
                            .unwrap_or("Personal")
                            .into(),
                    ),
                    "profile" => Some(engine.profile.clone()),
                    "agent" => Some(engine.agent_name().to_owned()),
                    "policy" => Some(
                        engine
                            .config
                            .policy_label(engine.policy_id.as_deref())
                            .to_owned(),
                    ),
                    "mode" => Some(
                        self.page_has_focus()
                            .then_some("Panel")
                            .or(submap)
                            .unwrap_or(if session.focus == Focus::Transcript {
                                "Transcript"
                            } else if session.editor.normal {
                                "Normal"
                            } else {
                                "Insert"
                            })
                            .to_owned(),
                    ),
                    "run" if session.task.as_ref().is_some_and(|task| task.planning) => {
                        Some(format!("Planning · {}", session.notice))
                    }
                    "run" => Some(session.notice.clone()),
                    "model" => Some(format!(
                        "{}/{}",
                        engine.provider_id,
                        engine.model.model_name()
                    )),
                    "effort" if !engine.effort.is_default() => {
                        Some(format!("Effort {}", engine.effort))
                    }
                    "context" => Some(session.context_summary()),
                    "todo" => session
                        .todo
                        .as_ref()
                        .filter(|list| list.done() < list.items.len())
                        .map(|list| format!("To-do {}/{}", list.done(), list.items.len())),
                    "tasks" if count > 0 || pending > 0 => Some(tasks.clone()),
                    "usage" => session.usage_summary(),
                    "branch" => self.status.branch().map(str::to_owned),
                    "processes" => match session.engine.running_background_processes() {
                        0 => None,
                        1 => Some("1 process".into()),
                        count => Some(format!("{count} processes")),
                    },
                    name if settings.status.commands.contains_key(name) => {
                        self.status.value(self.current, name).map(str::to_owned)
                    }
                    _ => None,
                })
                .filter(|item: &String| !item.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
        })
    }
}
use alsvith_core::Model;
