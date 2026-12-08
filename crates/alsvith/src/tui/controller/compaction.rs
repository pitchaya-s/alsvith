use std::{sync::Arc, time::Instant};

use alsvith_core::{CompactionOutcome, RunOutcome};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Controller, Update};
use crate::{safe_text, tui::state::Task};

impl Controller {
    pub(super) fn compact_context(&mut self) {
        let view = self.session();
        if !view.opened {
            self.set_notice("Start a conversation before compacting its context".into());
            return;
        }
        if let Some(notice) = view.resume_notice() {
            self.set_notice(notice.into());
            return;
        }
        if view.task.is_some() || view.queue.pending > 0 || view.queue.save.saving() {
            self.set_notice("Settle the active turn and queue before compacting".into());
            return;
        }
        if self.busy() >= view.engine.config.settings.execution.concurrent_turns {
            self.set_notice("Wait for available task capacity before compacting".into());
            return;
        }
        let id = view.id;
        let engine = view.engine.clone();
        let tx = self.tx.settled.clone();
        let cancel = CancellationToken::new();
        let view = self.session_mut();
        view.follow_latest();
        view.task = Some(Task {
            cancel: cancel.clone(),
            request: None,
            active_run: None,
            planning: false,
            paused: false,
            started: Instant::now(),
            label: "Compact context".into(),
        });
        view.queue.drain = true;
        view.notice = "Preparing context compaction".into();
        tokio::spawn(async move {
            let events = tx.clone();
            let result = engine
                .compact_session(
                    id,
                    Arc::new(move |event| {
                        let _ = events.send(Update::Event(Box::new(event)));
                    }),
                    &cancel,
                )
                .await;
            let pending = engine.queued_count(id).await.ok();
            let _ = tx.send(Update::CompactionDone(id, result, pending));
        });
    }

    pub(super) fn compaction_finished(
        &mut self,
        session: Uuid,
        result: Result<CompactionOutcome>,
        pending: Option<u32>,
    ) {
        let Some(view) = self.sessions.get_mut(&session) else {
            return;
        };
        view.task = None;
        if let Some(pending) = pending {
            view.queue.pending = pending;
        }
        let (completed, notice) = match result {
            Ok(CompactionOutcome::Compacted(checkpoint)) => (
                true,
                format!(
                    "Context compacted through event {}",
                    checkpoint.through_sequence
                ),
            ),
            Ok(CompactionOutcome::NothingToCompact) => {
                (true, "No earlier turns available to compact".into())
            }
            Ok(CompactionOutcome::Stopped(RunOutcome::Cancelled)) => {
                (false, "Context compaction cancelled".into())
            }
            Ok(CompactionOutcome::Stopped(stop)) => (
                false,
                format!(
                    "Compaction stopped · {}",
                    stop.detail().unwrap_or(stop.kind())
                ),
            ),
            Ok(CompactionOutcome::Failed(reason)) => {
                (false, format!("Compaction failed · {reason}"))
            }
            Err(error) => (false, format!("Compaction unavailable · {error:#}")),
        };
        view.notice = safe_text(&notice);
        view.queue.drain &= completed;
        self.drain(session, None, None);
    }
}
