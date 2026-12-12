mod actions;
mod activity;
mod agents;
mod approval;
mod attention;
mod changes;
mod checkpoints;
mod clipboard;
mod compaction;
mod connections;
mod discovery;
mod edits;
mod effort;
mod extensions;
mod grants;
mod hints;
mod hooks;
mod input;
mod keymaps;
mod layouts;
mod mcp;
mod memory;
mod overlay_input;
mod painting;
mod panel_focus;
mod picker_input;
mod pictures;
mod plans;
mod presets;
mod processes;
mod question_input;
mod questions;
mod queue;
mod reviews;
mod runs;
mod sessions;
mod skills;
mod suggestions;
mod tool_catalog;
mod transcript;
mod workspaces;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Weak},
    time::Instant,
};

use alsvith_core::{CompactionOutcome, Event, EventBody};
use alsvith_local::session::{SessionOrganization, TurnReceipt};
use alsvith_local::{
    config::{ExtensionSection, LoadedConfig},
    engine::{Engine, Options},
    mcp::ResourceMention,
    provider::HttpModel,
    service::{TaskDetail, WorkspaceTask},
    store::{TranscriptPage, TranscriptPosition},
    workspace::checkpoints::CheckpointInfo,
};
use alsvith_protocol::{
    PlanDraft, QuestionRecord, QuestionTarget, Receipt, Review, ReviewTarget, TaskTarget,
};
use anyhow::Result;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::safe_text;

use self::{
    connections::ReloadedSession,
    edits::{OperationPreview, RestoreCompletion},
    sessions::{ImportedView, OpenedSession},
};

use super::{
    picker::{Choice, Picker},
    shell,
    state::Session,
    status,
    suggestions::Mentioned,
    view::{QuestionViewport, Viewports},
};

const VIEW_LIMIT: usize = 24;

pub(super) enum Update {
    Event(Box<Event>),
    Preview(Arc<super::stream::Batch>),
    Activity(Uuid, u64, bool, Result<Box<activity::Observation>>),
    ActivityCancelled(Uuid, Result<Receipt>),
    ActivityDetail(Uuid, TaskTarget, Result<Box<TaskDetail>>),
    ScopedTasks(u64, Result<Vec<WorkspaceTask>>),
    ReviewLoaded(Uuid, ReviewTarget, Result<Review>),
    ReviewDecided(Uuid, ReviewTarget, Result<()>),
    GrantRevoked(Uuid, Result<()>),
    RestoreLoaded(u64, Result<Box<OperationPreview>>),
    RestoreFinished(Uuid, u64, Result<RestoreCompletion>),
    CheckpointSaved(Uuid, Result<CheckpointInfo>),
    OrganizationLoaded(u64, Result<Box<SessionOrganization>>),
    OrganizationSaved(Uuid, u64, Result<Box<SessionOrganization>>),
    SessionExported(Uuid, PathBuf, Result<usize>),
    SessionImported(Uuid, u64, Result<Box<ImportedView>>),
    QuestionLoaded(Uuid, QuestionTarget, Result<QuestionRecord>),
    QuestionAnswered(Uuid, QuestionTarget, Result<()>),
    PlanLoaded(u64, Result<PlanDraft>),
    Admitted(Uuid, bool, Result<TurnReceipt>, Option<u32>),
    Done(Uuid, Result<Option<TurnReceipt>>, Option<u32>),
    PauseRequested(Uuid, Uuid, Result<TurnReceipt>),
    CompactionDone(Uuid, Result<CompactionOutcome>, Option<u32>),
    Withdrawn(Uuid, Result<u32>),
    Choices(u64, Result<Vec<Choice>>, bool),
    History(u64, Uuid, Result<Box<OpenedSession>>),
    Transcript(
        u64,
        Uuid,
        TranscriptPosition,
        Result<Option<TranscriptPage>>,
    ),
    Connection(u64, Uuid, Options, Result<Arc<Engine>>),
    PresetLoaded(u64, Uuid, Preset, Options, Result<Arc<Engine>>),
    Reloaded(u64, Uuid, Result<Box<ReloadedSession>>),
    Source(u64, String, Result<String>),
    Mentions(Uuid, u64, Result<Vec<Mentioned>>),
    /// The text of an MCP prompt command, for the session it was typed in.
    Prompt(Uuid, String, Result<String>),
    /// The text of an MCP resource mentioned with `@`, for the session it was chosen in.
    Resource(Uuid, String, Result<(ResourceMention, String)>),
    /// What a status command printed, for the conversation it ran for.
    Status(Uuid, String, Result<String>),
    /// The workspace's changes, for the conversation `/diff` was asked in.
    Diff(Uuid, Result<super::diff::Changes>),
    /// The picture read from the clipboard, for the conversation it is attached to.
    Picture(Uuid, Result<Vec<u8>>),
    /// The numbers of the background processes `/stop-process` stopped, or why it could not.
    ProcessesStopped(Uuid, Vec<Result<u32>>),
}

#[derive(Clone, Copy)]
pub(super) enum Preset {
    Profile,
    Agent,
    Policy,
    Effort(alsvith_core::ReasoningEffort),
    Tools,
    Skills,
    Mcp(McpUpdate),
}

#[derive(Clone, Copy)]
pub(super) enum McpUpdate {
    Selection,
    Definitions,
    Reconnect,
}

impl Preset {
    fn label(self) -> &'static str {
        match self {
            Self::Profile => "Profile",
            Self::Agent => "Agent",
            Self::Policy => "Policy",
            Self::Effort(_) => "Reasoning effort",
            Self::Tools => "Tool selection",
            Self::Skills => "Skill selection",
            Self::Mcp(_) => "MCP connections",
        }
    }

    fn requires_empty_queue(self) -> bool {
        matches!(
            self,
            Self::Profile | Self::Policy | Self::Tools | Self::Mcp(_)
        )
    }

    fn saves_preset(self) -> bool {
        !matches!(
            self,
            Self::Mcp(McpUpdate::Definitions | McpUpdate::Reconnect)
        )
    }
}

#[derive(Clone)]
pub(super) struct Channels {
    pub settled: mpsc::UnboundedSender<Update>,
}

pub(super) enum TerminalAction {
    Edit {
        text: String,
        command: Option<Vec<String>>,
        target: EditorTarget,
    },
    Copy(String),
    /// A command of the user's own: the program that runs it, where, and whether to wait
    /// for Enter afterward.
    Shell {
        command: String,
        argv: Vec<String>,
        directory: Option<PathBuf>,
        pause: bool,
        /// Capture the output for the draft.
        share: bool,
    },
    ConnectProvider {
        config: Arc<LoadedConfig>,
        data: PathBuf,
    },
}

pub(super) enum EditorTarget {
    Draft,
    Extensions(ExtensionSection),
}

impl EditorTarget {
    pub(super) fn filename(&self) -> &'static str {
        match self {
            Self::Draft => "draft.txt",
            Self::Extensions(ExtensionSection::Mcp) => "mcp.lua",
            Self::Extensions(ExtensionSection::Skills) => "skills.lua",
        }
    }
}

enum Page {
    Pick(Box<Picker>),
    TaskDetail(Box<activity::TaskPage>),
    Plan(Box<plans::PlanPage>),
    Detail {
        title: String,
        body: String,
        scroll: usize,
        /// Color added and removed lines.
        diff: bool,
    },
}

enum Modal {
    Review(Box<reviews::ReviewPage>),
    Question(Box<questions::QuestionPage>),
    Restore(Box<edits::RestorePage>),
    Organization(Box<sessions::organization::OrganizationPage>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaintedReview {
    Tool(ReviewTarget),
    Restore(u64),
}

pub(super) struct Controller {
    sessions: BTreeMap<Uuid, Session>,
    launch_options: Options,
    current: Uuid,
    page: Option<Page>,
    modal: Option<Modal>,
    panel_focused: bool,
    request: u64,
    settings_requests: BTreeMap<Uuid, u64>,
    viewports: Option<(Uuid, Viewports)>,
    tx: Channels,
    ephemeral: Option<Weak<HttpModel>>,
    terminal_action: Option<TerminalAction>,
    clipboard_toast_until: Option<Instant>,
    submaps: Vec<String>,
    activity_inflight: Option<Uuid>,
    activity_generation: u64,
    activity_due: Instant,
    painted_review: Option<PaintedReview>,
    painted_plan: Option<Uuid>,
    painted_question: Option<(QuestionTarget, QuestionViewport)>,
    painted_task: Option<TaskTarget>,
    attention: attention::Attention,
    /// The window title the latest frame asks for, and the one the terminal was last sent.
    window_title: String,
    sent_window_title: String,
    /// A theme chosen with `/theme` for this run, in place of `ui.theme`.
    theme_override: Option<String>,
    /// The Git branch and the output of status commands.
    status: status::StatusSources,
}

impl Controller {
    pub(super) fn new(engine: Engine, options: Options, ephemeral: bool, tx: Channels) -> Self {
        let id = Uuid::new_v4();
        let engine = Arc::new(engine);
        let ephemeral = ephemeral.then(|| Arc::downgrade(&engine.model));
        let mut sessions = BTreeMap::new();
        sessions.insert(id, Session::new(id, engine, options.clone()));
        Self {
            sessions,
            launch_options: options,
            current: id,
            page: None,
            modal: None,
            panel_focused: false,
            request: 0,
            settings_requests: BTreeMap::new(),
            viewports: None,
            tx,
            ephemeral,
            terminal_action: None,
            clipboard_toast_until: None,
            submaps: Vec::new(),
            activity_inflight: None,
            activity_generation: 0,
            activity_due: Instant::now(),
            painted_review: None,
            painted_plan: None,
            painted_question: None,
            painted_task: None,
            attention: attention::Attention::default(),
            window_title: String::new(),
            sent_window_title: String::new(),
            theme_override: None,
            status: status::StatusSources::default(),
        }
    }

    pub(super) fn enhanced_keys(&self) -> bool {
        self.session().engine.config.settings.ui.enhanced_keys
    }

    /// The window title to send to the terminal, when the latest frame changed it. An empty
    /// title leaves the terminal's own in place.
    pub(super) fn changed_window_title(&mut self) -> Option<&str> {
        if self.window_title.is_empty() || self.window_title == self.sent_window_title {
            return None;
        }
        self.sent_window_title.clone_from(&self.window_title);
        Some(&self.sent_window_title)
    }

    pub(super) fn take_terminal_action(&mut self) -> Option<TerminalAction> {
        self.terminal_action.take()
    }

    pub(super) fn finish_external_edit(&mut self, target: EditorTarget, result: Result<String>) {
        match (target, result) {
            (EditorTarget::Draft, Ok(draft)) => {
                self.session_mut().editor.set(draft);
                self.sync_suggestions();
            }
            (EditorTarget::Extensions(section), Ok(lua)) => {
                self.finish_extension_edit(section, &lua)
            }
            (_, Err(error)) => self.set_notice(safe_text(&format!("{error:#}"))),
        }
    }

    /// Asks the event loop to run a command of the user's own on the real terminal.
    pub(super) fn run_shell(&mut self, command: &str) {
        let engine = &self.session().engine;
        let settings = &engine.config.settings.ui.shell;
        if !settings.enabled {
            self.set_notice("Shell commands are turned off in ui.shell".into());
        } else if command.is_empty() {
            let prefix = safe_text(&settings.prefix);
            self.set_notice(format!("Type a command after {prefix}"));
        } else {
            self.terminal_action = Some(TerminalAction::Shell {
                command: command.to_owned(),
                argv: shell::argv(settings),
                directory: engine.workspace.as_ref().map(PathBuf::from),
                pause: settings.pause,
                share: settings.share,
            });
        }
    }

    /// Reads the branch and starts the status commands that are due. Reports whether the
    /// status line changed.
    pub(super) fn refresh_status(&mut self) -> bool {
        let now = Instant::now();
        let view = self.current;
        let engine = self.session().engine.clone();
        let ui = self.session().ui.clone();
        let status = &ui.status;
        let directory = engine.workspace.as_ref().map(PathBuf::from);
        let mut changed =
            status.shows("branch") && self.status.refresh_branch(directory.as_deref(), now);
        if status.shows("processes") {
            changed |= self
                .status
                .refresh_processes(engine.running_background_processes());
        }
        let shown = status
            .commands
            .iter()
            .filter(|(name, _)| status.shows(name));
        for due in self.status.due(view, shown, now) {
            let tx = self.tx.settled.clone();
            let directory = directory.clone();
            let variables = vec![
                ("ALSVITH_SESSION", view.to_string()),
                ("ALSVITH_PROFILE", engine.profile.clone()),
                (
                    "ALSVITH_MODEL",
                    format!("{}/{}", engine.provider_id, engine.model.model_name()),
                ),
                (
                    "ALSVITH_WORKSPACE",
                    engine.workspace.clone().unwrap_or_default(),
                ),
            ];
            tokio::spawn(async move {
                let result = status::run(&due.command, directory, variables).await;
                let _ = tx.send(Update::Status(due.view, due.name, result));
            });
        }
        changed
    }

    pub(super) fn finish_shell(&mut self, command: &str, outcome: Result<shell::Finished>) {
        let finished = match outcome {
            Ok(finished) => finished,
            Err(error) => return self.set_notice(safe_text(&format!("{error:#}"))),
        };
        let described = shell::describe(finished.status);
        let Some(output) = finished.output else {
            return self.set_notice(described);
        };
        if output.trim().is_empty() {
            return self.set_notice(format!("{described} without output"));
        }
        let template = self
            .session()
            .engine
            .config
            .settings
            .ui
            .shell
            .share_placeholder
            .clone();
        let (placeholder, text) = shell::shared(command, &output, finished.status, &template);
        let editor = &mut self.session_mut().editor;
        if !editor.text().is_empty() && !editor.text().ends_with(char::is_whitespace) {
            editor.insert(" ");
        }
        editor.insert_block(placeholder, text);
        self.set_notice(format!("{described}. Its output is in the draft"));
    }

    fn session(&self) -> &Session {
        &self.sessions[&self.current]
    }
    fn session_mut(&mut self) -> &mut Session {
        self.sessions
            .get_mut(&self.current)
            .expect("active session exists")
    }

    fn uses_ephemeral_key(&self) -> bool {
        self.ephemeral
            .as_ref()
            .is_some_and(|model| model.ptr_eq(&Arc::downgrade(&self.session().engine.model)))
    }

    pub(super) fn mouse_enabled(&self) -> bool {
        self.session().engine.config.settings.ui.mouse
    }

    pub(super) fn busy(&self) -> usize {
        self.sessions
            .values()
            .filter(|view| view.task.is_some())
            .count()
    }

    pub(super) fn saving(&self) -> bool {
        self.sessions.values().any(|view| view.queue.save.saving())
    }

    pub(super) fn cancel_all(&mut self) {
        self.cancel_restore();
        for session in self.sessions.values_mut() {
            session.queue.drain = false;
            if let Some(task) = session.task.as_ref() {
                task.cancel.cancel();
            }
        }
    }

    pub(super) fn set_notice(&mut self, notice: String) {
        self.session_mut().notice = notice;
    }

    pub(super) fn streamed(&mut self, event: Event) {
        if event.session_id == self.current
            && matches!(
                &event.body,
                EventBody::ApprovalRequired { .. }
                    | EventBody::ApprovalResolved { .. }
                    | EventBody::QuestionAsked { .. }
                    | EventBody::QuestionReplied { .. }
                    | EventBody::ToolStarted { .. }
                    | EventBody::RunFinished { .. }
            )
        {
            self.activity_due = Instant::now();
        }
        if let Some(view) = self.sessions.get_mut(&event.session_id) {
            // Hooks inspect the event independently of the transcript projection.
            let hook = hooks::lifecycle(&event.body);
            let id = event.session_id;
            if view.local_event(event) && id == self.current {
                self.activity_due = Instant::now();
            }
            if let Some((event, tool, status)) = hook {
                self.run_ui_hooks(
                    id,
                    alsvith_local::config::hooks::Signal {
                        event,
                        tool: &tool,
                        status,
                    },
                );
            }
        }
    }

    pub(super) fn update(&mut self, update: Update) -> bool {
        match update {
            Update::Event(event) => self.streamed(*event),
            Update::Preview(batch) => {
                let mut foreground = false;
                for event in batch.take() {
                    foreground |= event.session_id == self.current;
                    self.streamed(event);
                }
                return foreground;
            }
            Update::Activity(session, generation, external, result) => {
                return self.activity_updated(session, generation, external, result);
            }
            Update::ActivityCancelled(session, result) => self.activity_cancelled(session, result),
            Update::ActivityDetail(session, task, result) => self.activity_detail_loaded(session, task, result),
            Update::ScopedTasks(request, result) => self.scoped_tasks_loaded(request, result),
            Update::ReviewLoaded(session, target, result) => self.review_loaded(session, target, result),
            Update::ReviewDecided(session, target, result) => self.review_decided(session, target, result),
            Update::GrantRevoked(session, result) => self.grant_revoked(session, result),
            Update::RestoreLoaded(request, result) => self.restore_loaded(request, result),
            Update::RestoreFinished(session, request, result) => self.restore_finished(session, request, result),
            Update::CheckpointSaved(session, result) => self.checkpoint_saved(session, result),
            Update::OrganizationLoaded(request, result) => self.organization_loaded(request, result),
            Update::OrganizationSaved(id, request, result) => self.organization_saved(id, request, result),
            Update::SessionExported(id, path, result) => self.session_exported(id, path, result),
            Update::SessionImported(id, request, result) => self.session_imported(id, request, result),
            Update::QuestionLoaded(session, target, result) => self.question_loaded(session, target, result),
            Update::QuestionAnswered(session, target, result) => self.question_answered(session, target, result),
            Update::PlanLoaded(request, result) if self.request == request => self.plan_loaded(result),
            Update::Admitted(id, initial, result, pending) => {
                self.admitted(id, initial, result, pending);
                self.refresh_queue_picker(id);
            }
            Update::Done(id, result, pending) => {
                self.finished(id, result, pending);
                self.refresh_queue_picker(id);
                if self.current == id { self.fetch_plans(); }
            }
            Update::PauseRequested(id, request, result) => {
                self.pause_request_saved(id, request, result);
                self.refresh_queue_picker(id);
            }
            Update::CompactionDone(id, result, pending) => {
                self.compaction_finished(id, result, pending);
                self.refresh_queue_picker(id);
            }
            Update::Withdrawn(id, result) => self.withdrawn(id, result),
            Update::Choices(request, result, scan_limited) => {
                self.apply_picker_choices(request, result, scan_limited);
            }
            Update::History(request, id, result) if self.request == request => match result {
                Ok(opened) => {
                    let OpenedSession { engine, options, history, transcript, preset_problem, draft } = *opened;
                    if let Some(loaded) = self.sessions.get_mut(&id) {
                        if loaded.task.is_none() && !loaded.queue.save.saving() {
                            loaded.replace_engine(engine);
                            loaded.options = options;
                            loaded.preset_problem = preset_problem;
                            if let Some(history) = history { loaded.load(history); }
                            if let Some(page) = transcript { loaded.show_archive(page); }
                        }
                        self.focus_session(id);
                    } else if let Some(history) = history {
                        let mut loaded = Session::new(id, engine, options);
                        loaded.preset_problem = preset_problem;
                        loaded.load(history);
                        if let Some(page) = transcript { loaded.show_archive(page); }
                        if let Some(draft) = draft { loaded.stage_fork(draft); }
                        if self.insert(loaded) { self.focus_session(id); }
                    }
                }
                Err(error) => self.set_notice(safe_text(&format!("Cannot open session · {error:#}"))),
            },
            Update::Transcript(request, id, position, result)
                if self.request == request && self.current == id =>
            {
                self.transcript_loaded(position, result);
            }
            Update::Connection(request, session, options, result)
                if self.finish_settings_request(request, session)
                    && self.request == request && self.current == session => match result {
                Ok(engine) => {
                    let id = Uuid::new_v4();
                    let mut view = Session::new(id, engine, options);
                    if view.notice.is_empty() {
                        view.notice = "New session · previous conversation kept".into();
                    }
                    if self.insert(view) { self.focus_session(id); }
                }
                Err(error) => self.set_notice(safe_text(&format!("Connection unchanged · {error:#}"))),
            },
            Update::Reloaded(request, id, result) if self.request == request => match result {
                Ok(reloaded) if self.sessions.get(&id).is_some_and(|view| {
                    let same_scope = view.engine.same_scope(&reloaded.engine);
                    let scope_ok = if reloaded.history.is_some() && view.scope_mismatch() {
                        true
                    } else if view.options.share_workspace == Some(true) {
                        same_scope && view.engine.provider_id == reloaded.engine.provider_id
                    } else {
                        !view.opened || same_scope
                    };
                    view.task.is_none() && !view.queue.save.saving() && scope_ok
                }) => {
                    if let Some(view) = self.sessions.get_mut(&id) {
                        let ReloadedSession { engine, options, preset, history } = *reloaded;
                        view.preset_problem = None;
                        view.replace_engine(engine);
                        view.options = options;
                        if let Some(history) = history { view.load(history); }
                        view.saved_preset = preset;
                        view.command_cursor = Default::default();
                        view.mentions.clear();
                        view.notice = "Configuration reloaded".into();
                        if id == self.current {
                            self.submaps.clear();
                            self.activity_generation += 1;
                            self.refresh_activity_now();
                        }
                    }
                }
                Ok(_) => self.set_notice("The new settings change this session's scope. Select a profile or restart to apply them".into()),
                Err(error) => self.set_notice(safe_text(&format!("Reload rejected · {}", error.root_cause()))),
            },
            Update::PresetLoaded(request, id, preset, options, result) if self.finish_settings_request(request, id) => {
                self.preset_loaded(id, preset, options, result);
            }
            Update::Mentions(session, request, result) => {
                return self.mentions_loaded(session, request, result);
            }
            Update::Prompt(session, command, result) => self.mcp_prompt_loaded(session, &command, result),
            Update::Resource(session, mention, result) => self.mcp_resource_loaded(session, &mention, result),
            Update::Diff(view, result) => self.diff_loaded(view, result),
            Update::Picture(view, result) => return self.picture_pasted(view, result),
            Update::ProcessesStopped(view, results) => {
                return self.processes_stopped(view, results);
            }
            Update::Status(view, name, result) => {
                return self.sessions.contains_key(&view)
                    && self.status.finished(view, name, result)
                    && view == self.current;
            }
            Update::Source(request, title, result) if self.request == request => match result {
                Ok(body) => self.set_page(Some(Page::Detail { title, body: safe_text(&body), scroll: 0, diff: false })),
                Err(error) => self.set_notice(format!("Cannot open source · {error:#}")),
            },
            _ => {}
        }
        true
    }

    fn next_request(&mut self) -> u64 {
        self.request += 1;
        self.request
    }

    fn start_settings_request(&mut self) -> u64 {
        let request = self.next_request();
        self.settings_requests.insert(self.current, request);
        request
    }

    fn finish_settings_request(&mut self, request: u64, session: Uuid) -> bool {
        if self.settings_requests.get(&session) != Some(&request) {
            return false;
        }
        self.settings_requests.remove(&session);
        true
    }

    fn settings_ready(&mut self) -> bool {
        if self.settings_requests.contains_key(&self.current) {
            self.set_notice("Wait for settings to finish loading".into());
            return false;
        }
        true
    }
    fn dismiss(&mut self) {
        let back = match self.page.take() {
            Some(Page::TaskDetail(task)) => task.back,
            Some(Page::Plan(plan)) => Some(plan.back),
            _ => None,
        };
        self.set_page(back.map(Page::Pick));
        self.next_request();
        self.refresh_activity_picker();
        self.fetch_plans();
    }
}
