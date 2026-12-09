use std::collections::BTreeSet;

use alsvith_core::{Event, EventBody};

use super::{Session, first_line, user_prompt};

#[derive(Default)]
pub(super) struct JournalView {
    through: i64,
    deferred_local: BTreeSet<i64>,
}

impl Session {
    pub(crate) fn journal_cursor(&self) -> i64 {
        self.journal.through
    }

    pub(crate) fn journal_needs_repair(&self) -> bool {
        !self.journal.deferred_local.is_empty()
    }

    pub(super) fn replay_history(&mut self, events: Vec<Event>) {
        self.journal = JournalView::default();
        self.observe_events(events);
    }

    /// Returns whether an earlier journal page has to be read before projecting the event.
    pub(crate) fn local_event(&mut self, event: Event) -> bool {
        self.update_local_task(&event);
        if let Some(sequence) = event.sequence {
            if sequence <= self.journal.through {
                return false;
            }
            if sequence > self.journal.through.saturating_add(1) {
                // Retain the origin for replay. The journal already holds the event body.
                self.journal.deferred_local.insert(sequence);
                return true;
            }
            self.journal.through = sequence;
        }
        self.apply(event, true);
        false
    }

    pub(crate) fn observe_events(&mut self, events: Vec<Event>) -> bool {
        let old = self.journal.through;
        let local_notice = (self.task.is_some() || !self.journal.deferred_local.is_empty())
            .then(|| self.notice.clone());
        for event in events {
            if let Some(sequence) = event.sequence
                && event.session_id == self.id
                && sequence > self.journal.through
            {
                self.journal.through = sequence;
                let local = self.journal.deferred_local.remove(&sequence);
                self.apply(event, local);
            }
        }
        if let Some(notice) = local_notice {
            self.notice = notice;
        }
        self.journal.through != old
    }

    fn update_local_task(&mut self, event: &Event) {
        if matches!(
            event.body,
            EventBody::RunStarted { .. } | EventBody::RunRecovered { .. }
        ) {
            self.resume_blocker = None;
        }
        let Some(task) = &mut self.task else {
            return;
        };
        match &event.body {
            EventBody::RunStarted { planning, .. } | EventBody::RunRecovered { planning, .. } => {
                task.request.get_or_insert(event.run_id);
                task.active_run = Some(event.run_id);
                task.planning = *planning;
            }
            EventBody::RunFinished { .. } if task.active_run == Some(event.run_id) => {
                task.active_run = None;
                task.planning = false;
                task.paused = false;
            }
            EventBody::RunPaused | EventBody::RunResumed => {
                task.paused = matches!(event.body, EventBody::RunPaused);
            }
            EventBody::UserMessage { text, .. } => task.label = first_line(user_prompt(text)),
            _ => {}
        }
    }
}
