use std::{sync::Arc, time::Instant};

use alsvith_local::session::{
    GitReviewTarget, RequestStatus, Scheduling, SessionPresetChanged, TurnReceipt,
};
use alsvith_local::{
    config::hooks::Lifecycle,
    engine::{Invocation, RunSignals},
    service::SessionService,
    store::ResumeBlocker,
};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Controller, Update, attention::Need};
use crate::{
    safe_text,
    tui::{
        state::{Draft, SaveState, Task, first_line},
        window::{self, Alert},
    },
};

enum Launch {
    Queued(Option<Uuid>),
    Recover(Uuid),
}

impl Controller {
    pub(super) fn pause_request(&mut self, paused: bool) {
        let view = self.session();
        let Some(request) = view.task.as_ref().and_then(|task| task.request) else {
            self.set_notice("There is no running turn to control".into());
            return;
        };
        let id = view.id;
        let store = view.engine.store.clone();
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = store.set_request_paused(request, paused).await;
            let _ = tx.send(Update::PauseRequested(id, request, result));
        });
    }

    pub(super) fn pause_request_saved(
        &mut self,
        id: Uuid,
        request: Uuid,
        result: Result<TurnReceipt>,
    ) {
        let Some(view) = self.sessions.get_mut(&id) else {
            return;
        };
        let Some(task) = &view.task else {
            return;
        };
        if task.request != Some(request) {
            return;
        }
        match result {
            Ok(receipt) if receipt.pause_requested && !task.paused => {
                view.notice = "Pause requested".into();
            }
            Ok(receipt) if !receipt.pause_requested && task.paused => {
                view.notice = "Resuming".into();
            }
            Ok(_) => {}
            Err(error) => view.notice = safe_text(&error.to_string()),
        }
    }

    pub(super) fn plan_turn(&mut self, prompt: &str, scheduling: Scheduling) {
        self.queue_or_start(Invocation {
            prompt: prompt.into(),
            planning: Some(alsvith_core::Planning::default()),
            scheduling,
            ..Invocation::default()
        });
    }

    pub(super) fn code_review_turn(&mut self, argument: &str, scheduling: Scheduling) {
        let argument = argument.trim();
        let (kind, supplied) = argument
            .split_once(char::is_whitespace)
            .unwrap_or((argument, ""));
        let (target, focus) = match kind {
            "base" | "commit" => {
                let revision_and_focus = supplied.trim_start();
                let (revision, focus) = revision_and_focus
                    .split_once(char::is_whitespace)
                    .unwrap_or((revision_and_focus, ""));
                if revision.is_empty() {
                    self.set_notice(format!("Use /code-review {kind} REVISION"));
                    return;
                }
                let target = if kind == "base" {
                    GitReviewTarget::Base(revision.into())
                } else {
                    GitReviewTarget::Commit(revision.into())
                };
                (target, focus)
            }
            "working" => (GitReviewTarget::WorkingTree, supplied),
            _ => (GitReviewTarget::WorkingTree, argument),
        };
        let mut turn = Invocation::for_code_review(target, Some(focus));
        turn.scheduling = scheduling;
        match turn.validate() {
            Ok(()) => {
                self.queue_or_start(turn);
            }
            Err(error) => self.set_notice(safe_text(&error.to_string())),
        }
    }

    pub(super) fn steer_run(&mut self, prompt: &str) {
        if prompt.trim().is_empty() {
            self.set_notice("Use /steer MESSAGE".into());
            return;
        }
        let Some(run) = self
            .session()
            .task
            .as_ref()
            .and_then(|task| task.active_run)
        else {
            self.set_notice("There is no running turn to steer".into());
            return;
        };
        self.queue_or_start(Invocation {
            prompt: prompt.into(),
            steer_run: Some(run),
            ..Invocation::default()
        });
    }

    pub(super) fn queue_or_start(&mut self, mut invocation: Invocation) -> bool {
        let from_composer = invocation.plan.is_none() && invocation.code_review.is_none();
        if !self.settings_ready() {
            if from_composer {
                self.session_mut().editor.set(invocation.prompt);
            }
            return false;
        }
        let live = self.busy();
        let session = self.current;
        let view = self.session_mut();
        let background = invocation.scheduling == Scheduling::Background;
        let queue_while_active = background
            && view.preset_problem.is_none()
            && matches!(view.resume_blocker, Some(ResumeBlocker::Active));
        if let Some(notice) = view.resume_notice()
            && !queue_while_active
        {
            view.notice = notice.into();
            if from_composer {
                view.editor.set(invocation.prompt);
            }
            return false;
        }
        if !matches!(view.queue.save, SaveState::Idle) {
            view.notice = if view.queue.save.saving() {
                "Wait for the current request to finish saving".into()
            } else {
                "Use the session queue to retry the unsaved request".into()
            };
            if from_composer {
                view.editor.set(invocation.prompt);
            }
            return false;
        }
        if from_composer && invocation.steer_run.is_none() {
            invocation.attachments = std::mem::take(&mut view.source_paths);
            invocation.pictures = std::mem::take(&mut view.pictures);
        }
        invocation.effort = Some(view.engine.effort);
        let draft = Draft {
            request: Uuid::new_v4(),
            invocation,
        };
        let initial = !background
            && view.task.is_none()
            && view.queue.pending == 0
            && live < view.engine.config.settings.execution.concurrent_turns;
        if initial {
            view.queue.drain = true;
        }
        self.save_request(session, draft, initial);
        true
    }

    pub(super) fn retry_admission(&mut self) {
        if !self.settings_ready() {
            return;
        }
        let view = self.session_mut();
        if !matches!(view.queue.save, SaveState::Retry(_)) {
            return;
        }
        let SaveState::Retry(draft) = std::mem::take(&mut view.queue.save) else {
            unreachable!()
        };
        self.save_request(self.current, draft, false);
    }

    fn save_request(&mut self, session: Uuid, draft: Draft, initial: bool) {
        let view = self.sessions.get_mut(&session).expect("known session");
        let engine = view.engine.clone();
        let resume = view.opened;
        let expected = view.saved_preset.clone();
        let conversation_view = view.conversation_view;
        let request = draft.request;
        let input = draft.invocation.clone();
        view.queue.save = SaveState::Saving(draft);
        if view.task.is_none() {
            view.notice = "Saving request".into();
        }
        let tx = self.tx.settled.clone();
        tokio::spawn(async move {
            let result = engine
                .enqueue_checked(session, resume, request, input, expected, conversation_view)
                .await;
            let pending = if result.is_ok() {
                engine.queued_count(session).await.ok()
            } else {
                None
            };
            let _ = tx.send(Update::Admitted(session, initial, result, pending));
        });
    }

    pub(super) fn admitted(
        &mut self,
        session: Uuid,
        initial: bool,
        result: Result<TurnReceipt>,
        pending: Option<u32>,
    ) {
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        let SaveState::Saving(draft) = std::mem::take(&mut view.queue.save) else {
            return;
        };
        let receipt = match result {
            Ok(receipt) => receipt,
            Err(error) => {
                if let Some(link) = draft.invocation.plan {
                    if view.task.is_none() {
                        view.queue.drain = false;
                    }
                    let notice = safe_text(&format!("Plan could not be submitted · {error:#}"));
                    view.notice = notice.clone();
                    self.plan_submitted(session, link, Some(notice));
                    return;
                }
                view.queue.save = SaveState::Retry(draft);
                if view.task.is_none() {
                    view.queue.drain = false;
                }
                view.notice = if error.is::<SessionPresetChanged>() {
                    "Saved settings changed · Reopen, then /queue".into()
                } else {
                    safe_text(&format!(
                        "Request could not be saved · {error:#} · Open the session queue to retry"
                    ))
                };
                return;
            }
        };
        if !view.opened {
            view.name = first_line(&draft.invocation.prompt);
            view.opened = true;
            view.saved_preset = Some(view.engine.session_preset().clone());
            if let Some(target) = view.engine.session_preset().target.as_ref() {
                view.options.use_session_workspace(target);
            }
        }
        let queued = receipt.status == RequestStatus::Queued;
        view.queue.pending = pending.unwrap_or_else(|| view.queue.pending + u32::from(queued));
        let background = receipt.scheduling == Scheduling::Background;
        if view.task.is_none() {
            view.notice = if queued && background {
                "Queued for supervisor".into()
            } else if queued {
                format!(
                    "{} queued · open the session queue to run",
                    view.queue.pending
                )
            } else {
                format!("Request is {}", receipt.status.as_str())
            };
        } else if queued && draft.invocation.steer_run.is_some() {
            view.notice = "Steering queued".into();
        }
        let expected = initial.then_some(receipt.request_id);
        let label = initial.then(|| first_line(&draft.invocation.prompt));
        if let Some(link) = draft.invocation.plan {
            self.plan_submitted(session, link, None);
        }
        if queued && !background {
            self.drain(session, expected, label);
        } else if background && self.current == session {
            self.refresh_activity_now();
        }
    }

    pub(super) fn start_queue(&mut self) {
        if !self.settings_ready() {
            return;
        }
        let live = self.busy();
        let view = self.session_mut();
        if let Some(notice) = view.resume_notice() {
            view.notice = notice.into();
            return;
        }
        if view.task.is_some() || view.queue.save.saving() {
            return;
        }
        let limit = view.engine.config.settings.execution.concurrent_turns;
        if live >= limit {
            view.notice = format!("{limit} active turns · queue retained");
            return;
        }
        view.queue.drain = true;
        self.launch(self.current, Launch::Queued(None), None);
    }

    pub(super) fn recover_turn(&mut self, receipt: TurnReceipt) {
        if !self.settings_ready() {
            return;
        }
        let live = self.busy();
        let view = self.session_mut();
        if view.preset_problem.is_some() {
            view.notice = "Saved preset unavailable · load a profile".into();
            return;
        }
        if view.task.is_some() || view.queue.save.saving() {
            return;
        }
        let limit = view.engine.config.settings.execution.concurrent_turns;
        if live >= limit {
            view.notice = format!("{limit} active turns · try recovery again when one finishes");
            return;
        }
        view.queue.drain = false;
        self.launch(
            self.current,
            Launch::Recover(receipt.request_id),
            Some(receipt.prompt_preview),
        );
    }

    pub(super) fn drain(&mut self, session: Uuid, expected: Option<Uuid>, label: Option<String>) {
        let view = &self.sessions[&session];
        if !view.queue.drain || view.queue.save.saving() || view.task.is_some() {
            return;
        }
        if view.queue.pending == 0 {
            self.sessions
                .get_mut(&session)
                .expect("known session")
                .queue
                .drain = false;
            return;
        }
        if self.busy() < view.engine.config.settings.execution.concurrent_turns {
            self.launch(session, Launch::Queued(expected), label);
        } else {
            let view = self.sessions.get_mut(&session).expect("known session");
            view.queue.drain = false;
            view.notice = format!(
                "{} queued · concurrent turn limit reached",
                view.queue.pending
            );
        }
    }

    fn launch(&mut self, session: Uuid, launch: Launch, label: Option<String>) {
        let view = self.sessions.get_mut(&session).expect("known session");
        view.follow_latest();
        let cancel = CancellationToken::new();
        let request = match launch {
            Launch::Queued(_) => {
                view.queue.pending = view.queue.pending.saturating_sub(1);
                None
            }
            Launch::Recover(id) => Some(id),
        };
        view.task = Some(Task {
            cancel: cancel.clone(),
            request,
            active_run: None,
            planning: false,
            paused: false,
            started: Instant::now(),
            label: label.unwrap_or_else(|| view.name.clone()),
        });
        view.notice = if request.is_some() {
            "Recovering turn"
        } else {
            "Starting turn"
        }
        .into();
        let engine = view.engine.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let emit_tx = tx.clone();
            let reviewer = SessionService::new(engine.store.clone()).reviewer(session, |_| {});
            let signals = RunSignals {
                reviewer,
                emit: Arc::new(move |event| {
                    if event.sequence.is_none() {
                        let _ = emit_tx.stream.try_send(event);
                    } else {
                        let _ = emit_tx.settled.send(Update::Event(Box::new(event)));
                    }
                }),
                cancel,
            };
            let result = match launch {
                Launch::Queued(expected) => engine.run_queued(session, expected, signals).await,
                Launch::Recover(id) => engine.recover_request(session, id, signals).await.map(Some),
            };
            let pending = engine.queued_count(session).await.ok();
            let _ = tx.settled.send(Update::Done(session, result, pending));
        });
    }

    pub(super) fn finished(
        &mut self,
        session: Uuid,
        result: Result<Option<TurnReceipt>>,
        pending: Option<u32>,
    ) {
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        let lifecycle = match &result {
            Ok(Some(receipt)) => Some(match receipt.status {
                RequestStatus::Completed => Lifecycle::RunCompleted,
                RequestStatus::Cancelled => Lifecycle::RunCancelled,
                _ => Lifecycle::RunFailed,
            }),
            Ok(None) => None,
            Err(_) => Some(Lifecycle::RunFailed),
        };
        view.queue.drain &= matches!(lifecycle, Some(Lifecycle::RunCompleted));
        if let Some(pending) = pending {
            view.queue.pending = pending;
        }
        view.finish(result);
        if let Some(lifecycle) = lifecycle {
            if view.engine.config.settings.notifications.completion == "bell"
                && session != self.current
            {
                window::alert(Alert::Bell);
            }
            match lifecycle {
                Lifecycle::RunCompleted => self.alert(session, Need::Finished),
                Lifecycle::RunFailed => self.alert(session, Need::Failed),
                _ => {}
            }
            self.run_ui_hooks(session, lifecycle.into());
        }
        self.drain(session, None, None);
    }
}
