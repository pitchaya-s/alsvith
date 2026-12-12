use alsvith_core::{Event, EventBody, Status};
use alsvith_local::{
    config::{Disclosure, Ui},
    session::media_line,
    store::TranscriptPage,
};

use super::{Session, user_prompt};
use crate::tui::entry::{Entry, Role, Transcript};

impl Session {
    pub(crate) fn timeline(&self) -> &Transcript {
        self.archive.as_ref().unwrap_or(&self.transcript)
    }

    pub(crate) fn hold_stream(&mut self) {
        if !self.is_archived() {
            let summary = if self.ui.presentation.reasoning.enabled {
                self.reasoning_stream.as_str()
            } else {
                ""
            };
            self.transcript.hold_preview(&self.stream, summary);
        }
    }

    pub(crate) fn timeline_mut(&mut self) -> &mut Transcript {
        self.archive.as_mut().unwrap_or(&mut self.transcript)
    }

    pub(crate) fn is_archived(&self) -> bool {
        self.archive.is_some()
    }

    pub(crate) fn follow_latest(&mut self) {
        self.archive = None;
        self.transcript.follow();
    }

    pub(crate) fn show_archive(&mut self, page: TranscriptPage) {
        let mut transcript = Transcript::with_edit_previews(page.edit_previews);
        for event in page.events {
            append(&mut transcript, &event, &self.ui, false);
        }
        transcript.select_sequence(page.anchor);
        self.archive = Some(transcript);
    }
}

pub(super) fn append(transcript: &mut Transcript, event: &Event, ui: &Ui, live: bool) {
    let diff = transcript.edit_diff(&event.body);
    if let Some(mut entry) = project(event, ui, live) {
        entry.edit_diff = diff;
        transcript.push(entry);
    }
}

fn project(event: &Event, ui: &Ui, live: bool) -> Option<Entry> {
    let mut entry = match &event.body {
        EventBody::UserSteering {
            text,
            check: Some(check),
            ..
        } => Entry::content(format!("Finish check {check} did not pass"), text, false),
        EventBody::UserMessage { text, media } => match media_line(text, media.len()) {
            Some(pictures) => Entry::message(
                Role::User,
                &format!("{}\n\n{pictures}", user_prompt(text).trim_end()),
            ),
            None => Entry::message(Role::User, user_prompt(text)),
        },
        EventBody::UserSteering { text, .. } => Entry::message(Role::User, user_prompt(text)),
        EventBody::ModelFinished {
            response,
            reasoning_summary,
        } if !response.text.is_empty() || !reasoning_summary.trim().is_empty() => {
            Entry::assistant(&response.text, reasoning_summary)
        }
        EventBody::ToolFinished { result, .. } => {
            let expanded = ui
                .tools
                .get(&result.name)
                .or_else(|| ui.tools.get("default"))
                .map_or(result.status != Status::Completed, |mode| {
                    *mode == Disclosure::Expanded
                });
            Entry::tool(result, expanded)
        }
        EventBody::EffectAcknowledged { id, restored: true } => Entry::content(
            "Workspace edit restored",
            &format!("Saved edit {id}"),
            false,
        ),
        EventBody::WorkspaceRewound {
            id,
            before,
            edits,
            changes,
            conversation_view,
            recovery_files,
        }
        | EventBody::WorkspaceRedone {
            id,
            before,
            edits,
            changes,
            conversation_view,
            recovery_files,
        } => {
            let mut body = format!(
                "Before turn {before} · {} saved edits · {changes} paths updated\n{id}",
                edits.len()
            );
            for path in recovery_files {
                body.push_str(&format!("\nRetained recovery file {}", path.display()));
            }
            let redo = matches!(event.body, EventBody::WorkspaceRedone { .. });
            let title = match (redo, conversation_view.is_some()) {
                (true, true) => "Conversation and workspace restored",
                (false, true) => "Conversation and workspace rewound",
                (true, false) => "Workspace rewind redone",
                (false, false) => "Workspace rewound",
            };
            Entry::content(title, &body, false)
        }
        EventBody::WorkspaceRestorationsInherited { edits } => Entry::content(
            "Inherited workspace restorations",
            &format!(
                "{} restored edits from the source conversation",
                edits.len()
            ),
            false,
        ),
        EventBody::ContextCompacted { omitted_messages } => Entry::content(
            "Context",
            &format!(
                "Using a smaller context window · {omitted_messages} earlier messages remain in history"
            ),
            false,
        ),
        EventBody::ContextCheckpoint { checkpoint } => Entry::content(
            "Context",
            &format!(
                "Saved a summary through event {}",
                checkpoint.through_sequence
            ),
            false,
        ),
        EventBody::ContextCompactionFailed { reason } => {
            Entry::content("Context summary unavailable", reason, false)
        }
        EventBody::McpUnavailable { server, summary } => {
            Entry::content(format!("MCP {server} unavailable"), summary, false)
        }
        EventBody::RunFinished {
            outcome, detail, ..
        } if !live && outcome != "completed" => Entry::content(
            format!("Run {outcome}"),
            detail.as_deref().unwrap_or("The turn stopped."),
            false,
        ),
        _ => return None,
    };
    entry.sequence = event.sequence;
    Some(entry)
}
