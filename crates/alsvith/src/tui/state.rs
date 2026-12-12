mod display;
mod journal;
mod spending;
mod transcript;

use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Instant};

use alsvith_core::{ContextUsage, Event, EventBody};
use alsvith_local::session::{Picture, RequestStatus, TurnReceipt, user_prompt};
use alsvith_local::{
    engine::{Engine, Invocation, Options},
    store::{ResumeBlocker, SessionHistory, SessionPreset, SessionState},
    tools::TodoList,
};
use alsvith_protocol::{QuestionTarget, SessionActivity};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::safe_text;

use super::{
    commands::CommandCursor,
    composer::Editor,
    entry::{Entry, Transcript},
    keys::Focus,
    questionnaire::Questionnaire,
    suggestions::Mentions,
};

pub(super) struct Session {
    pub id: Uuid,
    pub opened: bool,
    pub name: String,
    pub archived: bool,
    pub imported: bool,
    pub engine: Arc<Engine>,
    pub options: Options,
    pub editor: Editor,
    pub command_cursor: CommandCursor,
    pub mentions: Mentions,
    pub focus: Focus,
    pub ui: Arc<alsvith_local::config::Ui>,
    display_override: Option<String>,
    pub layout_override: Option<String>,
    transcript: Transcript,
    archive: Option<Transcript>,
    pub source_paths: Vec<PathBuf>,
    /// Pictures pasted for the next message.
    pub pictures: Vec<Picture>,
    pub activity: Option<SessionActivity>,
    pub local_settlement: Option<(Uuid, RequestStatus)>,
    pub session_state_stale: bool,
    pub shown_reviews: Vec<Uuid>,
    pub shown_questions: Vec<(QuestionTarget, Option<Questionnaire>)>,
    journal: journal::JournalView,
    pub task: Option<Task>,
    pub queue: Queue,
    pub notice: String,
    /// The model's to-do list from its latest completed update in the loaded history.
    pub todo: Option<TodoList>,
    pub stream: String,
    pub reasoning_stream: String,
    pub context: Option<ContextUsage>,
    pub last_input: Option<u64>,
    pub output_total: u64,
    latest_model_request: Option<spending::ModelRequestUsage>,
    pub omitted: usize,
    pub resume_blocker: Option<ResumeBlocker>,
    pub saved_preset: Option<SessionPreset>,
    pub conversation_view: Option<Uuid>,
    pub preset_problem: Option<String>,
    model_step: Option<(Uuid, u32)>,
}

#[derive(Default)]
pub(super) struct Queue {
    pub pending: u32,
    pub drain: bool,
    pub save: SaveState,
}

#[derive(Default)]
pub(super) enum SaveState {
    #[default]
    Idle,
    Saving(Draft),
    Retry(Draft),
}

impl SaveState {
    pub(super) fn saving(&self) -> bool {
        matches!(self, Self::Saving(_))
    }
}

pub(super) struct Draft {
    pub request: Uuid,
    pub invocation: Invocation,
}

pub(super) struct Task {
    pub cancel: CancellationToken,
    pub request: Option<Uuid>,
    pub active_run: Option<Uuid>,
    pub planning: bool,
    pub paused: bool,
    pub started: Instant,
    pub label: String,
}

impl Session {
    pub(super) fn new(id: Uuid, engine: Arc<Engine>, options: Options) -> Self {
        let notice = engine
            .connection_notices
            .first()
            .map(|notice| safe_text(&notice.to_string()))
            .unwrap_or_default();
        Self {
            id,
            opened: false,
            name: "New conversation".into(),
            archived: false,
            imported: false,
            ui: display::resolve(&engine, None),
            display_override: None,
            engine,
            options,
            editor: Editor::default(),
            command_cursor: CommandCursor::default(),
            mentions: Mentions::default(),
            focus: Focus::Editor,
            layout_override: None,
            transcript: Transcript::default(),
            archive: None,
            source_paths: Vec::new(),
            pictures: Vec::new(),
            activity: None,
            local_settlement: None,
            session_state_stale: false,
            shown_reviews: Vec::new(),
            shown_questions: Vec::new(),
            journal: journal::JournalView::default(),
            task: None,
            queue: Queue::default(),
            notice,
            todo: None,
            stream: String::new(),
            reasoning_stream: String::new(),
            context: None,
            last_input: None,
            output_total: 0,
            latest_model_request: None,
            omitted: 0,
            resume_blocker: None,
            saved_preset: None,
            conversation_view: None,
            preset_problem: None,
            model_step: None,
        }
    }

    pub(super) fn load(&mut self, history: SessionHistory) {
        self.opened = true;
        self.activity = None;
        self.rebuild_transcript(history.events, history.edit_previews);
        self.conversation_view = history.state.conversation_view;
        self.observe_session_state_fields(&history.state);
        self.resume_blocker = history.state.resume_blocker;
        self.saved_preset = history.state.preset;
        if let Some(target) = self
            .saved_preset
            .as_ref()
            .and_then(|preset| preset.target.as_ref())
        {
            self.options.use_session_workspace(target);
        }
        self.queue.drain = false;
        self.notice = self
            .resume_notice()
            .unwrap_or("Resumed conversation")
            .into();
    }

    pub(super) fn observe_session_state(&mut self, state: SessionState) {
        self.observe_session_state_fields(&state);
        self.resume_blocker = state.resume_blocker;
    }

    pub(super) fn refresh_conversation(&mut self, history: SessionHistory) {
        self.rebuild_transcript(history.events, history.edit_previews);
        self.activity = None;
        self.conversation_view = history.state.conversation_view;
        self.observe_session_state(history.state);
    }

    fn rebuild_transcript(&mut self, events: Vec<Event>, edit_previews: BTreeMap<Uuid, String>) {
        self.editor.clear_history();
        self.transcript = Transcript::with_edit_previews(edit_previews);
        self.archive = None;
        self.todo = None;
        self.context = None;
        self.last_input = None;
        self.output_total = 0;
        self.latest_model_request = None;
        self.omitted = 0;
        self.replay_history(events);
        self.model_step = None;
        self.stream.clear();
        self.reasoning_stream.clear();
    }

    fn observe_session_state_fields(&mut self, state: &SessionState) {
        self.session_state_stale = false;
        self.queue.pending = state.queued;
        self.name = first_line(&state.title);
        self.archived = state.archived;
        self.imported = state.imported;
    }

    pub(super) fn resume_notice(&self) -> Option<&'static str> {
        match self.resume_blocker.as_ref() {
            Some(ResumeBlocker::ScopeMismatch { .. }) => Some("Browse only"),
            _ if self.preset_problem.is_some() => Some("Saved preset unavailable · load a profile"),
            Some(ResumeBlocker::Active) => Some("Active elsewhere"),
            Some(ResumeBlocker::PendingEffect(_)) => Some("Effect pending"),
            None => None,
        }
    }

    pub(super) fn scope_mismatch(&self) -> bool {
        matches!(
            self.resume_blocker,
            Some(ResumeBlocker::ScopeMismatch { .. })
        )
    }

    fn apply(&mut self, event: Event, live: bool) {
        transcript::append(&mut self.transcript, &event, &self.ui, live);
        match event.body {
            EventBody::RunStarted { .. } => {
                self.opened = true;
                self.omitted = 0;
            }
            EventBody::RunRecovered { .. } => self.omitted = 0,
            EventBody::RunPaused => self.notice = "Paused".into(),
            EventBody::RunResumed => self.notice = "Resumed".into(),
            EventBody::UserMessage { text, .. } => {
                self.editor.remember(user_prompt(&text));
            }
            EventBody::UserSteering {
                check: Some(check), ..
            } => {
                self.notice = format!("Finish check {check} did not pass. Work continues");
            }
            EventBody::UserSteering { text, .. } => {
                self.editor.remember(user_prompt(&text));
                self.notice = "Steering applied".into();
            }
            EventBody::ModelStarted { step, context } => {
                self.transcript.discard_preview();
                self.stream.clear();
                self.reasoning_stream.clear();
                self.model_step = Some((event.run_id, step));
                self.context = context;
                self.last_input = None;
                self.notice = if step == 1 {
                    "Waiting for model".into()
                } else {
                    format!("Waiting for model · step {step}")
                };
            }
            EventBody::ModelRetryScheduled {
                attempt,
                wait_millis,
                ..
            } => {
                self.notice = format!("Retry {attempt} in {:.1}s", wait_millis as f64 / 1000.0);
            }
            EventBody::TextDelta { text, step }
                if live && self.model_step == Some((event.run_id, step)) =>
            {
                append_preview(&mut self.stream, &text, super::stream::TEXT_LIMIT);
                self.notice = "Responding".into();
            }
            EventBody::ReasoningSummaryDelta { text, step }
                if live && self.model_step == Some((event.run_id, step)) =>
            {
                append_preview(
                    &mut self.reasoning_stream,
                    &text,
                    alsvith_core::MAX_REASONING_SUMMARY_BYTES,
                );
                let reasoning = &self.ui.presentation.reasoning;
                if reasoning.enabled && self.stream.is_empty() {
                    self.notice.clone_from(&reasoning.label);
                }
            }
            EventBody::ToolCallProgress {
                step,
                name,
                argument_bytes,
                ..
            } if live && self.model_step == Some((event.run_id, step)) => {
                let renderers = &self.ui.presentation.renderers;
                let label = name.as_deref().map_or("tool call", |name| {
                    renderers
                        .get(name)
                        .and_then(|renderer| renderer.label.as_deref())
                        .unwrap_or(name)
                });
                self.notice = if argument_bytes == 0 {
                    format!("Preparing {label}")
                } else {
                    format!("Preparing {label} · {argument_bytes} B")
                };
            }
            EventBody::ModelFinished { response, .. } => {
                self.model_step = None;
                self.transcript.discard_preview();
                self.stream.clear();
                self.reasoning_stream.clear();
                if let Some(usage) = response.usage {
                    self.last_input = Some(usage.input_tokens);
                    self.output_total = self.output_total.saturating_add(usage.output_tokens);
                }
            }
            EventBody::ModelRequestFinished {
                spent,
                usage,
                elapsed_ms,
                first_delta_ms,
                fallback,
                ..
            } => {
                if let Some(fallback) = fallback {
                    self.notice = format!("Answered by {}", safe_text(&fallback.model));
                }
                self.latest_model_request = Some(spending::ModelRequestUsage {
                    spend: spent,
                    reported: usage.is_some(),
                    elapsed_ms,
                    first_delta_ms,
                });
            }
            EventBody::ApprovalRequired { .. } => self.notice = "Waiting for review".into(),
            EventBody::QuestionAsked { .. } => self.notice = "Waiting for answer".into(),
            EventBody::QuestionReplied { .. } => self.notice = "Answer recorded".into(),
            EventBody::ToolStarted { name, plan, .. } => {
                self.notice = format!("Running {} · {}", safe_text(&name), safe_text(&plan.target))
            }
            EventBody::ToolFinished { result, .. } => {
                if let Some(list) = TodoList::from_result(&result) {
                    self.todo = Some(list);
                }
            }
            EventBody::ContextCompacted { omitted_messages } => self.omitted = omitted_messages,
            EventBody::ContextOverflowRetry { .. } if live => {
                self.notice = "Model context limit · reducing context".into();
            }
            EventBody::ContextCompactionStarted { .. } if live => {
                self.notice = "Summarizing earlier context".into();
            }
            EventBody::ContextCheckpoint { checkpoint } => {
                self.omitted = 0;
                if let Some(usage) = checkpoint.usage {
                    self.output_total = self.output_total.saturating_add(usage.output_tokens);
                }
            }
            _ => {}
        }
    }

    pub(super) fn finish(&mut self, result: Result<Option<TurnReceipt>>) {
        if let Ok(Some(receipt)) = &result {
            self.local_settlement = Some((receipt.request_id, receipt.status));
        }
        let cancelled = self
            .task
            .take()
            .is_some_and(|task| task.cancel.is_cancelled());
        self.model_step = None;
        let (stopped, notice) = match result {
            Ok(Some(receipt)) if receipt.status == RequestStatus::Completed => {
                (false, "Ready".into())
            }
            Ok(Some(receipt)) if receipt.status == RequestStatus::Cancelled => {
                (true, "Cancelled".into())
            }
            Ok(Some(receipt)) => (
                true,
                safe_text(receipt.detail.as_deref().unwrap_or(receipt.status.as_str())),
            ),
            Ok(None) if cancelled => (false, "Cancelled · queue retained".into()),
            Ok(None) => (false, "Queue idle · check the session queue".into()),
            Err(error) => (true, safe_text(&format!("{error:#}"))),
        };
        if !self.stream.is_empty() && stopped {
            self.transcript.push(Entry::content(
                "Assistant · interrupted",
                &self.stream,
                true,
            ));
        }
        self.transcript.discard_preview();
        self.stream.clear();
        self.reasoning_stream.clear();
        self.notice = notice;
        if stopped {
            self.transcript
                .push(Entry::content("Turn stopped", &self.notice, false));
        }
    }

    pub(super) fn task_status(&self) -> String {
        if self.has_reviews() {
            return "waiting for review".into();
        }
        if let Some(task) = self.task.as_ref() {
            if task.paused {
                return "paused".into();
            }
            let seconds = task.started.elapsed().as_secs();
            format!("running · {:02}:{:02}", seconds / 60, seconds % 60)
        } else {
            self.notice.clone()
        }
    }

    pub(super) fn has_reviews(&self) -> bool {
        self.activity
            .as_ref()
            .is_some_and(|activity| !activity.reviews.is_empty())
    }

    pub(super) fn has_questions(&self) -> bool {
        self.activity
            .as_ref()
            .is_some_and(|activity| !activity.questions.is_empty())
    }

    pub(super) fn context_summary(&self) -> String {
        let Some(context) = self.context.as_ref() else {
            return String::new();
        };
        let input = self
            .last_input
            .unwrap_or(context.estimated_input_tokens as u64);
        let percent = input.saturating_mul(100) / context.window.max(1) as u64;
        let estimated = if self.last_input.is_none() { "≈" } else { "" };
        format!("Context {estimated}{percent}%")
    }

    pub(super) fn context_detail(&self) -> String {
        let mut text = format!(
            "Recipient\n{}\n\nWorkspace\n{}",
            self.engine.model.label(),
            self.engine
                .workspace
                .as_deref()
                .unwrap_or("Conversation without a workspace")
        );
        text.push_str(match (&self.engine.workspace, self.engine.workspace_shared) {
            (None, _) => "\nUse /workspace to select a folder for file tools or attachments.",
            (Some(_), true) => "\nEligible workspace context may be sent to this model.",
            (Some(_), false) => "\nOnly explicit attachments are included. Use /workspace to share eligible content.",
        });
        let folders: Vec<_> = self
            .engine
            .added_folders()
            .map(|(name, root)| format!("{name} · {}", root.display()))
            .collect();
        if !folders.is_empty() {
            text.push_str("\n\nAdded folders, read-only\n");
            text.push_str(&folders.join("\n"));
        }
        text.push_str(&format!(
            "\n\nProfile\n{}\n\nAgent\n{}\n\nApproval policy\n{}\n\nReasoning effort\n{}",
            self.engine.profile,
            self.engine.agent_name(),
            self.engine
                .config
                .policy_label(self.engine.policy_id.as_deref()),
            self.engine.effort
        ));
        if let Some(problem) = &self.preset_problem {
            text.push_str(&format!("\n\nSaved preset unavailable\n{problem}\nReload a corrected configuration or choose a profile."));
        }
        if let Some(blocker) = &self.resume_blocker {
            text.push_str(&format!(
                "\n\nResume status\n{}",
                safe_text(&blocker.to_string())
            ));
            match blocker {
                ResumeBlocker::Active => {
                    text.push_str("\nReopen the session after the other client finishes.");
                }
                ResumeBlocker::ScopeMismatch { .. } => {
                    text.push_str("\nRestore the saved connection and workspace settings, then use /reload or reopen this session.");
                }
                ResumeBlocker::PendingEffect(effect) => {
                    text.push_str(&format!(
                        "\nReview with alsvth sessions show {}.\nAcknowledge with alsvth sessions acknowledge {} {}.",
                        self.id, self.id, effect.id
                    ));
                }
            }
        }
        if let Some(usage) = self.context.as_ref() {
            text.push_str(&format!("\n\nLatest request\n{} estimated input tokens\n{} planned output reserve · {} context window\n{} output tokens reported for this session\n{} earlier messages omitted from the current window",
                usage.estimated_input_tokens, usage.reserved_output, usage.window, self.output_total, self.omitted));
            if usage.excerpted_tool_results > 0 {
                text.push_str(&format!(
                    "\nTool results sent as excerpts · {}",
                    usage.excerpted_tool_results
                ));
            }
            if let Some(sequence) = usage.checkpoint_through_sequence {
                text.push_str(&format!(
                    "\nEarlier context summarized through event {sequence}"
                ));
            }
        }
        if let Some(usage) = &self.latest_model_request {
            text.push_str(&usage.describe());
        }
        if !self.source_paths.is_empty() || !self.pictures.is_empty() {
            text.push_str("\n\nAttached to next turn\n");
            text.push_str(
                &self
                    .source_paths
                    .iter()
                    .map(|path| path.display().to_string())
                    .chain(self.pictures.iter().map(|picture| {
                        format!(
                            "{}, {} KiB",
                            safe_text(&picture.name),
                            picture.image.file_bytes().div_ceil(1024)
                        )
                    }))
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
        }
        for notice in &self.engine.connection_notices {
            text.push_str("\n\n");
            text.push_str(&safe_text(&notice.to_string()));
        }
        text
    }
}

fn append_preview(preview: &mut String, text: &str, limit: usize) {
    if preview.len() < limit {
        preview.push_str(&safe_text(text));
        preview.truncate(preview.floor_char_boundary(limit));
    }
}

pub(super) fn first_line(prompt: &str) -> String {
    let line = prompt
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("Conversation");
    let clean = safe_text(line);
    clean[..clean.floor_char_boundary(clean.len().min(110))].to_owned()
}

use alsvith_core::Model as _;
