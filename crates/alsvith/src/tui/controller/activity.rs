use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use alsvith_local::store::ResumeBlocker;
use alsvith_protocol::Status;
use anyhow::Result;
use uuid::Uuid;

use crate::{safe_text, tui::picker::Kind};

use super::{Controller, Page, Update};

mod observation;
mod scoped;
mod tasks;
pub(in crate::tui) use observation::Observation;
use observation::{Follow, parent_status};
pub(super) use tasks::{TaskPage, task_label};

const ACTIVE_INTERVAL: Duration = Duration::from_millis(175);
const IDLE_INTERVAL: Duration = Duration::from_secs(1);

impl Controller {
    pub(crate) fn refresh_activity(&mut self) {
        if self.activity_inflight.is_some() || Instant::now() < self.activity_due {
            return;
        }
        let view = self.session();
        if !view.opened {
            return;
        }
        let visible = matches!(&self.page, Some(Page::Pick(picker)) if matches!(picker.kind, Kind::Tasks { .. } | Kind::Reviews | Kind::Questions))
            || self.modal.is_some()
            || matches!(self.page, Some(Page::TaskDetail(_)));
        let interval = if visible
            || view.task.is_some()
            || matches!(view.resume_blocker, Some(ResumeBlocker::Active))
            || view
                .activity
                .iter()
                .any(|activity| activity.active().next().is_some())
        {
            ACTIVE_INTERVAL
        } else {
            IDLE_INTERVAL
        };
        let session = view.id;
        let generation = self.activity_generation;
        let observing_external = view.task.is_none();
        let engine = view.engine.clone();
        let follow = Follow {
            cursor: view.journal_cursor(),
            conversation_view: view.conversation_view,
            read_events: observing_external || view.journal_needs_repair(),
            check_state: observing_external && !view.queue.save.saving(),
            refresh_state: view.session_state_stale
                || matches!(view.resume_blocker, Some(ResumeBlocker::Active)),
            prior_status: view.activity.as_ref().and_then(parent_status),
        };
        let tx = self.tx.settled.clone();
        self.activity_due = Instant::now() + interval;
        self.activity_inflight = Some(session);
        tokio::spawn(async move {
            let result = follow.poll(engine, session).await;
            let _ = tx.send(Update::Activity(
                session,
                generation,
                observing_external,
                result,
            ));
        });
    }

    pub(super) fn refresh_activity_now(&mut self) {
        self.activity_due = Instant::now();
        self.refresh_activity();
    }

    pub(super) fn activity_updated(
        &mut self,
        parent: Uuid,
        generation: u64,
        observing_external: bool,
        result: Result<Box<Observation>>,
    ) -> bool {
        if self.activity_inflight == Some(parent) {
            self.activity_inflight = None;
        }
        if self.current != parent || self.activity_generation != generation {
            self.refresh_activity_now();
            return false;
        }
        let observation = match result {
            Ok(observation) => observation,
            Err(error) => {
                if self.refresh_activity_picker() {
                    self.activity_notice(format!("Cannot load activity · {error:#}"));
                    return true;
                }
                return false;
            }
        };
        let Observation {
            activity,
            events,
            state,
            history,
            engine,
        } = *observation;
        let view = self.session_mut();
        let status = parent_status(&activity);
        let prior = view.activity.as_ref().and_then(parent_status);
        let status_changed = view.activity.is_some() && prior != status;
        let observed_local_settlement = status.is_some_and(|(request, status)| {
            view.local_settlement.is_some_and(|(local, settled)| {
                local == request && settled.as_str() == status.as_str()
            })
        });
        let external = observing_external && view.task.is_none() && !view.queue.save.saving();
        let same_engine = Arc::ptr_eq(&view.engine, &engine);
        let changed = view.activity.as_ref() != Some(&activity);
        let previous_pending = view.queue.pending;
        let prior_notice = view.notice.clone();
        let mut error_notice = None;
        let mut progressed = false;
        let mut revised = false;
        if external
            && same_engine
            && let Some(history) = history
        {
            match history {
                Ok(history) if history.state.conversation_view != view.conversation_view => {
                    view.refresh_conversation(history);
                    view.notice = "Conversation history updated".into();
                    revised = true;
                }
                Ok(_) => {}
                Err(error) => {
                    error_notice = Some(format!("Cannot load conversation history · {error:#}"))
                }
            }
        }
        if view.task.is_none() || view.journal_needs_repair() {
            match events {
                Ok(events) => {
                    progressed = view.observe_events(events);
                    if observed_local_settlement {
                        view.notice.clone_from(&prior_notice);
                    }
                }
                Err(error) => {
                    error_notice = Some(format!("Cannot follow conversation · {error:#}"))
                }
            }
        }
        let more = progressed && view.journal_cursor() < activity.committed_through;
        if view.task.is_none() && (progressed || status_changed) {
            view.session_state_stale = true;
        }
        if external && same_engine {
            view.queue.pending = activity.queued;
            if status.is_some_and(|(_, status)| status == Status::Running)
                && view.resume_blocker.is_none()
            {
                view.resume_blocker = Some(ResumeBlocker::Active);
                view.notice = "Active elsewhere".into();
            }
            if let Some(state) = state {
                match state {
                    Ok(state) => {
                        let blocker_changed = view.resume_blocker != state.resume_blocker;
                        view.observe_session_state(state);
                        // A late observation of a local result cannot replace an operator command notice.
                        if blocker_changed
                            || (!observed_local_settlement && (status_changed || progressed))
                        {
                            view.notice = view
                                .resume_notice()
                                .map(str::to_owned)
                                .unwrap_or_else(|| finished_notice(&activity));
                        }
                    }
                    Err(error) => {
                        error_notice = Some(format!("Cannot refresh conversation · {error:#}"))
                    }
                }
            }
        }
        view.activity = Some(activity);
        let queue_changed = previous_pending != view.queue.pending || status_changed;
        let notice_changed = view.notice != prior_notice || error_notice.is_some();
        if more {
            self.activity_due = Instant::now();
        }
        if let Some(message) = error_notice {
            self.activity_due = Instant::now() + IDLE_INTERVAL;
            self.activity_notice(message);
        }
        if changed {
            self.refresh_activity_picker();
            self.sync_task_detail();
        }
        if revised {
            self.fetch_branch_picker();
            self.fetch_timeline();
        }
        if queue_changed {
            self.refresh_queue_picker(parent);
        }
        self.alert_pending();
        let reviews = self.sync_reviews();
        let questions = self.sync_questions();
        reviews || questions || changed || progressed || revised || queue_changed || notice_changed
    }

    pub(crate) fn refresh_activity_picker(&mut self) -> bool {
        let Some(Page::Pick(picker)) = &self.page else {
            return false;
        };
        let choices = match picker.kind {
            Kind::Tasks { children, scope } => {
                self.task_choices(children, scope, &picker.scoped_tasks)
            }
            Kind::Reviews => self.review_choices(),
            Kind::Questions => self.question_choices(),
            _ => return false,
        };
        if let Some(Page::Pick(picker)) = &mut self.page {
            picker.replace_activity_choices(choices);
            picker.loading = false;
        }
        true
    }

    pub(super) fn activity_notice(&mut self, notice: String) {
        let notice = safe_text(&notice);
        if let Some(Page::Pick(picker)) = &mut self.page
            && matches!(
                picker.kind,
                Kind::Tasks { .. } | Kind::Reviews | Kind::Questions
            )
        {
            picker.notice = Some(notice);
        } else {
            self.set_notice(notice);
        }
    }
}

fn finished_notice(activity: &alsvith_protocol::SessionActivity) -> String {
    let Some(task) = &activity.parent else {
        return "Ready".into();
    };
    let receipt = &task.receipt;
    match receipt.status {
        Status::Running => "Active elsewhere".into(),
        Status::Queued if receipt.background => "Queued for supervisor".into(),
        Status::Queued => "Queued · /queue".into(),
        Status::Completed => "Ready".into(),
        Status::Cancelled => "Cancelled".into(),
        Status::Interrupted => "Interrupted · /queue".into(),
        _ => safe_text(receipt.detail.as_deref().unwrap_or(receipt.status.as_str())),
    }
}
