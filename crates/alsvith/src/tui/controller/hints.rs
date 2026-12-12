use crate::tui::{
    keys::{Focus, key_for, key_for_suggestions},
    state::Session,
};

use super::Controller;

impl Controller {
    pub(super) fn conversation_hints(session: &Session, suggestions_open: bool) -> String {
        let ui = &session.ui;
        let keys = &ui.keys;
        let needs_input = session.has_reviews() || session.has_questions();
        if suggestions_open && !needs_input {
            return ui
                .presentation
                .command_suggestions
                .hints
                .iter()
                .filter_map(|hint| {
                    key_for_suggestions(keys, &hint.action)
                        .map(|key| format!("{key} {}", hint.label))
                })
                .collect::<Vec<_>>()
                .join(" · ");
        }
        let shortcut = |action, label| {
            key_for(keys, session.focus, session.editor.normal, action)
                .map(|key| format!("{key} {label}"))
        };
        if session.is_archived() && !needs_input && session.resume_blocker.is_none() {
            return [
                shortcut("transcript.older_page", "older messages"),
                shortcut("transcript.newer_page", "newer messages"),
                shortcut("transcript.follow", "latest"),
            ]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" · ");
        }
        let queue = if session.queue.pending > 0
            || !matches!(session.queue.save, crate::tui::state::SaveState::Idle)
        {
            ui.actions.iter().find_map(|(name, action)| {
                (action.enabled && action.action == "queue.open").then(|| {
                    match session.queue.save {
                        crate::tui::state::SaveState::Saving(_) => format!("/{name} saving"),
                        crate::tui::state::SaveState::Retry(_) => format!("/{name} retry save"),
                        crate::tui::state::SaveState::Idle => {
                            format!("/{name} · {} queued", session.queue.pending)
                        }
                    }
                })
            })
        } else {
            None
        };
        let paused = session
            .timeline()
            .position()
            .filter(|_| !needs_input && !session.is_archived());
        let pieces = if needs_input {
            let input_hint = |action_name, label| {
                shortcut(action_name, label).or_else(|| {
                    ui.actions.iter().find_map(|(name, action)| {
                        (action.enabled && action.action == action_name)
                            .then(|| format!("/{name} {label}"))
                    })
                })
            };
            let review = session
                .has_reviews()
                .then(|| input_hint("review.open", "approvals"))
                .flatten();
            let question = session
                .has_questions()
                .then(|| input_hint("question.open", "questions"))
                .flatten();
            vec![review, question, shortcut("tasks.open", "tasks")]
        } else if session.focus == Focus::Transcript {
            vec![
                shortcut("transcript.next", "next"),
                shortcut("transcript.page_up", "scroll"),
                shortcut("transcript.toggle", "expand"),
                shortcut("transcript.open_source", "source"),
                shortcut("transcript.copy", "copy"),
                shortcut("editor.complete_or_focus", "editor")
                    .or_else(|| shortcut("focus.toggle", "editor")),
            ]
        } else if session.task.is_some() {
            vec![
                queue.or_else(|| shortcut("editor.submit", "queue a follow-up")),
                Some("Ctrl+C cancel".into()),
                shortcut("tasks.open", "tasks"),
            ]
        } else if session.resume_blocker.is_some() {
            let context = shortcut("context.open", "recovery").or_else(|| {
                ui.actions.iter().find_map(|(name, action)| {
                    (action.enabled && action.action == "context.open")
                        .then(|| format!("/{name} recovery"))
                })
            });
            vec![context, shortcut("commands.open", "palette")]
        } else if !session.opened && session.timeline().last().is_none() {
            vec![
                shortcut("editor.submit", "send"),
                shortcut("editor.newline", "newline"),
                queue.or_else(|| Some("/ commands".into())),
                shortcut("commands.open", "palette"),
                shortcut("policy.cycle", "policy"),
                Some("@ files".into()),
            ]
        } else {
            vec![
                shortcut("editor.submit", "send"),
                shortcut("editor.newline", "newline"),
                queue.or_else(|| Some("/ commands".into())),
                Some("@ files".into()),
                shortcut("transcript.page_up", "scroll"),
                shortcut("editor.complete_or_focus", "transcript")
                    .or_else(|| shortcut("focus.toggle", "transcript")),
                shortcut("transcript.copy", "copy"),
                shortcut("policy.cycle", "policy"),
                shortcut("commands.open", "palette"),
            ]
        };
        let mut hints = pieces.into_iter().flatten().collect::<Vec<_>>();
        if let Some((index, total)) = paused {
            let mut label = format!("Reading {index}/{total}");
            if let Some(key) = shortcut("transcript.follow", "latest") {
                label = format!("{key} · {label}");
            }
            hints.insert(0, label);
        } else if session.focus == Focus::Transcript
            && !needs_input
            && let Some(key) = shortcut("transcript.follow", "follow")
        {
            hints.push(key);
        }
        hints.join(" · ")
    }
}
