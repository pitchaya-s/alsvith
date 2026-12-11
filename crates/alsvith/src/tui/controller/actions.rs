use std::path::PathBuf;

use alsvith_local::config::{ActionArgs, AgentScope, Direction, ListScope};
use alsvith_local::engine::Invocation;
use alsvith_local::session::SessionEdit;
use uuid::Uuid;

use super::{Controller, EditorTarget, Page, TerminalAction};
use crate::tui::{keys::Focus, picker::Kind};

impl Controller {
    pub(super) fn slash(&mut self, name: &str, arg: &str) -> bool {
        let action = self
            .session()
            .engine
            .config
            .settings
            .ui
            .action_binding(name)
            .map(|binding| (binding.action.clone(), binding.args.clone()));
        if let Some((action, args)) = action {
            return self.action(&action, args.as_ref(), arg);
        }
        let prompt = self
            .session()
            .engine
            .mcp_prompts()
            .iter()
            .any(|entry| entry.command == name);
        if prompt {
            self.fetch_mcp_prompt(name, arg);
            return false;
        }
        match self.session().engine.command(name, arg) {
            Ok(command) => self.queue_command(command),
            Err(error) => self.set_notice(crate::safe_text(&format!("{error:#}"))),
        }
        false
    }

    pub(super) fn action(&mut self, action: &str, args: Option<&ActionArgs>, input: &str) -> bool {
        let defaults = ActionArgs::default();
        let args = args.unwrap_or(&defaults);
        if action.starts_with("picker.") {
            return self.picker_action(action, args);
        }
        let argument = if input.is_empty() {
            args.text.as_deref().unwrap_or_default()
        } else {
            input
        };
        let selection = argument.trim();
        let query = if argument.is_empty() {
            args.query.as_deref().unwrap_or_default()
        } else {
            argument
        };
        let kind = match action {
            "commands.open" => Some(Kind::Commands),
            "tasks.open" => Some(Kind::Tasks {
                children: args.children.unwrap_or_default(),
                scope: args.list_scope.unwrap_or(ListScope::Session),
            }),
            "queue.open" => Some(Kind::Queue),
            "grants.open" => Some(Kind::Grants),
            "edits.open" => Some(Kind::Edits),
            "checkpoints.open" => Some(Kind::Checkpoints {
                prune: args.prune.unwrap_or(false),
            }),
            "history.open" => Some(Kind::History),
            "session.fork" => Some(Kind::Forks),
            "session.rewind" => Some(Kind::Rewinds {
                conversation: args.include_conversation.unwrap_or(false),
                stage_prompt: args.stage_prompt.unwrap_or(true),
            }),
            "session.timeline" => Some(Kind::Timeline {
                list: args.conversation.unwrap_or_default(),
                stage_prompt: args.stage_prompt.unwrap_or(true),
            }),
            "session.branches" => Some(Kind::Branches),
            "transcript.find" => Some(Kind::Find),
            "tools.open" => Some(Kind::Tools),
            "mcp.open" => Some(Kind::Mcp),
            "skills.open" => Some(Kind::Skills),
            "provider.open" if selection.is_empty() => Some(Kind::Providers),
            "model.open" if selection.is_empty() => Some(Kind::Models),
            "effort.open" if selection.is_empty() => Some(Kind::Effort),
            "layout.open" if selection.is_empty() => Some(Kind::Layouts),
            "theme.open" if selection.is_empty() => Some(Kind::Themes),
            "profile.open" => Some(Kind::Profiles),
            "agents.open" => {
                let scope = args.scope.unwrap_or(AgentScope::All);
                Some(Kind::Agents {
                    scope,
                    profile_first: scope == AgentScope::All && args.profile_first.unwrap_or(false),
                })
            }
            "policy.open" if selection.is_empty() => Some(Kind::Policies),
            "source.attach" if argument.is_empty() => Some(Kind::Files),
            "skill.use" if selection.is_empty() => Some(Kind::Skills),
            _ => None,
        };
        if let Some(kind) = kind {
            self.open_picker(kind, query.into(), None, args.sort_by, args.placement);
            return false;
        }
        match action {
            "checkpoint.save" => self.save_workspace_checkpoint(selection),
            "session.redo" if self.session().opened => {
                self.open_restore(
                    alsvith_local::workspace::RestoreTarget::Redo { redo: None },
                    false,
                );
            }
            "session.redo" => self.set_notice("No saved workspace rewind to redo".into()),
            "sessions.open" => self.open_session_picker(query, args),
            "provider.open" => self.select_provider(selection),
            "model.open" => self.select_model(selection, None),
            "effort.open" => self.parse_effort(selection),
            "layout.open" => self.select_layout(Some(selection.into())),
            "layout.reset" => self.select_layout(None),
            "theme.open" => self.select_theme(Some(selection.into())),
            "theme.reset" => self.select_theme(None),
            "policy.open" => self.select_policy(selection),
            "policy.cycle" => self.cycle_policy(),
            "review.open" => self.open_reviews(
                query.into(),
                args.sort_by,
                args.placement,
                args.list.unwrap_or(false),
            ),
            "question.open" => self.open_questions(query, args),
            "plan.open" => self.open_plans(query, args),
            "agents.cycle" => self.cycle_agent(
                args.scope.unwrap_or(AgentScope::Profile),
                args.direction.unwrap_or_default() == Direction::Next,
            ),
            "agents.select" if !selection.is_empty() => self.select_agent(selection),
            "agents.select" => self.set_notice("Enter an agent name".into()),
            "application.quit" => return self.request_quit(),
            "session.new" => self.new_session(),
            "session.branch" => self.branch(None),
            "session.organize" => self.open_organization(self.current),
            "session.export" => self.export_session(selection),
            "session.import" => self.import_session(selection),
            "session.rename" | "session.move" if selection.is_empty() => {
                self.open_organization(self.current)
            }
            "session.rename" => {
                self.edit_current_organization(SessionEdit::Rename(Some(selection.into())))
            }
            "session.move" => {
                self.edit_current_organization(SessionEdit::Move(Some(selection.into())))
            }
            "session.tag" | "session.untag" if selection.is_empty() => {
                self.set_notice("Enter one or more tags".into())
            }
            "session.tag" => self.edit_current_organization(SessionEdit::Tag(
                selection
                    .split(',')
                    .map(str::trim)
                    .map(str::to_owned)
                    .collect(),
            )),
            "session.untag" => self.edit_current_organization(SessionEdit::Untag(
                selection
                    .split(',')
                    .map(str::trim)
                    .map(str::to_owned)
                    .collect(),
            )),
            "session.archive" => self.edit_current_organization(SessionEdit::Archive(true)),
            "session.unarchive" => self.edit_current_organization(SessionEdit::Archive(false)),
            "session.steer" => self.steer_run(argument),
            "session.plan" if argument.trim().is_empty() => self.open_plans("", args),
            "session.plan" => self.plan_turn(argument, args.delivery.unwrap_or_default()),
            "session.code_review" => {
                self.code_review_turn(argument, args.delivery.unwrap_or_default())
            }
            "session.pause" => self.pause_request(true),
            "session.continue" => self.pause_request(false),
            "memory.open" => self.memory_notes(),
            "memory.save" => self.memory_save(argument),
            "session.resume" => match Uuid::parse_str(argument) {
                Ok(id) => self.open_session(id),
                Err(_) => self.set_notice("Use /resume SESSION_ID".into()),
            },
            "context.open" => {
                self.set_page(Some(Page::Detail {
                    title: "Context".into(),
                    body: self.session().context_detail(),
                    scroll: 0,
                    diff: false,
                }));
            }
            "context.compact" => self.compact_context(),
            "diff.open" => self.open_diff(),
            "picture.paste" => self.paste_picture(),
            "processes.open" => self.open_processes(),
            "processes.stop" => self.stop_processes(argument),
            "source.attach" => self.attach(PathBuf::from(argument)),
            "workspace.open" => self.workspace_picker(query.trim(), args.sort_by, args.placement),
            "skill.use" => self.use_skill(selection),
            "source.clear" => {
                let view = self.session_mut();
                view.source_paths.clear();
                view.pictures.clear();
            }
            "history.previous" => self.session_mut().editor.history_previous(),
            "history.next" => self.session_mut().editor.history_next(),
            "editor.undo" => self.session_mut().editor.undo(),
            "editor.redo" => self.session_mut().editor.redo(),
            "editor.external" => {
                let session = self.session();
                self.terminal_action = Some(TerminalAction::Edit {
                    text: session.editor.expanded(),
                    command: session.engine.config.settings.ui.editor.clone(),
                    target: EditorTarget::Draft,
                });
            }
            "shell.run" => self.run_shell(selection),
            "editor.newline" => {
                self.session_mut().focus = Focus::Editor;
                self.session_mut().editor.insert("\n");
            }
            "editor.submit" if !selection.is_empty() => {
                self.queue_or_start(Invocation {
                    prompt: argument.into(),
                    scheduling: args.delivery.unwrap_or_default(),
                    ..Invocation::default()
                });
            }
            "editor.submit" if self.session().focus == Focus::Editor => {
                return self.submit_editor(args.delivery.unwrap_or_default());
            }
            "editor.complete_or_focus" => {
                if self.session().focus != Focus::Editor || !self.complete() {
                    self.toggle_focus();
                }
            }
            "transcript.next" => self.step_transcript(1),
            "transcript.previous" => self.step_transcript(-1),
            "transcript.scroll_up" => self.scroll_transcript(-1, false),
            "transcript.scroll_down" => self.scroll_transcript(1, false),
            "transcript.page_up" => self.scroll_transcript(-1, true),
            "transcript.page_down" => self.scroll_transcript(1, true),
            "transcript.older_page" => self.page_transcript(false),
            "transcript.newer_page" => self.page_transcript(true),
            "transcript.first" => {
                self.session_mut().focus = Focus::Transcript;
                self.session_mut().timeline_mut().first();
            }
            "transcript.follow" => self.return_to_latest(),
            "transcript.toggle" => {
                let session = self.session_mut();
                let expanded = session
                    .engine
                    .config
                    .settings
                    .ui
                    .presentation
                    .reasoning
                    .expanded;
                session.timeline_mut().toggle(expanded);
            }
            "transcript.open_source" => self.open_source(),
            "transcript.copy" => self.copy_message(),
            "focus.toggle" => self.toggle_focus(),
            "panel.focus" => self.toggle_panel_focus(),
            "config.reload" => self.reload(),
            "submap.leave" => {
                self.leave_submap();
            }
            "submap.reset" => self.submaps.clear(),
            action if action.starts_with("submap.enter.") => {
                self.enter_submap(&action["submap.enter.".len()..])
            }
            command if command.starts_with("command.") => {
                let name = &command["command.".len()..];
                if self
                    .session()
                    .engine
                    .config
                    .settings
                    .ui
                    .action_binding(name)
                    .is_some()
                {
                    return self.slash(name, "");
                }
                let argument = self.session().editor.expanded();
                match self.session().engine.command(name, &argument) {
                    Ok(command) => {
                        self.session_mut().editor.take();
                        self.queue_command(command);
                    }
                    Err(error) => self.set_notice(crate::safe_text(&format!("{error:#}"))),
                }
            }
            _ => self.set_notice("Action unavailable in this view".into()),
        }
        false
    }

    fn toggle_focus(&mut self) {
        let view = self.session_mut();
        view.focus = match view.focus {
            Focus::Editor => {
                view.timeline_mut().select_latest();
                Focus::Transcript
            }
            Focus::Transcript => Focus::Editor,
        };
    }
}
