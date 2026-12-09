mod batch;
mod replay;

use std::{collections::HashMap, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    ActionResult, Completion, Event, EventBody, OutputContract, Prompt, RunHistory, ToolResult,
};

use self::replay::Replay;

use super::{
    CompactionPolicy, Run, RunAllowance, RunOutcome,
    context::turn::TurnContext,
    limits::{wall_deadline, wall_remaining},
    repetition::RepetitionGuard,
    validate_images, validate_prompt,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RecoveryCheckpoint {
    key: String,
    deadline_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    operator_input: bool,
}

impl RecoveryCheckpoint {
    pub(super) fn new(key: String, allowance: Duration, operator_input: bool) -> Result<Self> {
        let deadline_ms =
            wall_deadline(allowance).context("could not record the recovery deadline")?;
        Ok(Self {
            key,
            deadline_ms,
            operator_input,
        })
    }

    pub fn time_left(&self) -> Duration {
        wall_remaining(self.deadline_ms)
    }

    pub(super) fn operator_input(&self) -> bool {
        self.operator_input
    }
}

pub(super) struct ActiveTurn {
    pub(super) prompt: Prompt,
    pub(super) progress: Progress,
}

impl ActiveTurn {
    pub(super) fn new(prompt: Prompt) -> Self {
        Self {
            prompt,
            progress: Progress::default(),
        }
    }
}

#[derive(Default)]
pub(super) struct Progress {
    step: u32,
    pub(super) calls_used: u32,
    pub(super) retries_used: u32,
    /// Finish checks that have already sent the model back to work in this turn.
    pub(super) objections: u32,
    pub(super) retry_after: Option<u64>,
    input_budget: Option<usize>,
    attempted_compaction: bool,
    messages: Vec<Replayed>,
}

enum Replayed {
    Reply(Completion, Vec<ToolResult>),
    Steering(String),
}

impl Progress {
    pub(super) fn replay(
        self,
        history: &mut TurnContext<'_>,
        repetition: &mut RepetitionGuard,
    ) -> u32 {
        history.restore_projection(self.input_budget, self.attempted_compaction);
        for message in self.messages {
            match message {
                Replayed::Reply(reply, receipts) => {
                    repetition.restore(&reply.calls, &receipts);
                    history.record_reply(reply, receipts);
                }
                Replayed::Steering(text) => {
                    repetition.clear();
                    history.record_steering(text);
                }
            }
        }
        self.step + 1
    }
}

/// A replay of the committed prefix of one interrupted run.
pub struct Recovery {
    session_id: Uuid,
    run_id: Uuid,
    checkpoint: RecoveryCheckpoint,
    active: ActiveTurn,
    boundary: Vec<EventBody>,
}

impl Recovery {
    /// Execution intents that the recovery boundary will settle atomically.
    pub fn settled_intents(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.boundary.iter().filter_map(|event| match event {
            EventBody::ToolFinished { id, .. } => *id,
            _ => None,
        })
    }

    pub fn from_events(session_id: Uuid, run_id: Uuid, events: Vec<Event>) -> Result<Self> {
        Self::from_events_with_delegations(session_id, run_id, events, HashMap::new())
    }

    /// Restore durable results for unresolved child intents supplied by the host store.
    pub fn from_events_with_delegations(
        session_id: Uuid,
        run_id: Uuid,
        events: Vec<Event>,
        observations: HashMap<Uuid, ActionResult>,
    ) -> Result<Self> {
        let mut reconciled = HashMap::new();
        for event in &events {
            match &event.body {
                EventBody::EffectAcknowledged { id, restored } => {
                    reconciled.insert(*id, *restored);
                }
                EventBody::WorkspaceRewound { edits, .. } => {
                    reconciled.extend(edits.iter().map(|&id| (id, true)));
                }
                EventBody::WorkspaceRedone { edits, .. } => {
                    for id in edits {
                        reconciled.remove(id);
                    }
                }
                EventBody::WorkspaceRestorationsInherited { edits } => {
                    reconciled.extend(edits.iter().map(|&id| (id, true)));
                }
                _ => {}
            }
        }
        let mut events = events.into_iter();
        let start = events
            .next()
            .context("recovery requires a recorded run start")?;
        let EventBody::RunStarted {
            recovery, planning, ..
        } = start.body
        else {
            bail!("recovery must begin at the run start");
        };
        let checkpoint = recovery.context("this run has no recovery checkpoint")?;
        let input = events
            .next()
            .context("recovery requires a recorded user prompt")?;
        ensure!(
            [
                (&start.session_id, &start.run_id),
                (&input.session_id, &input.run_id)
            ]
            .into_iter()
            .all(|(&session, &run)| session == session_id && run == run_id),
            "run start or prompt belongs to a different execution"
        );
        let EventBody::UserMessage { text, images } = input.body else {
            bail!("recovery must begin with its original prompt");
        };
        validate_prompt(&text)?;
        validate_images(&images)?;
        let mut active = ActiveTurn::new(Prompt { text, images });
        let mut replay = Replay::default();
        for event in events {
            ensure!(
                event.session_id == session_id,
                "recovery crossed a session boundary"
            );
            if matches!(
                event.body,
                EventBody::EffectAcknowledged { .. }
                    | EventBody::WorkspaceRewound { .. }
                    | EventBody::WorkspaceRedone { .. }
                    | EventBody::WorkspaceRestorationsInherited { .. }
            ) {
                continue;
            }
            ensure!(event.run_id == run_id, "recovery crossed a run boundary");
            replay.record(event.body, &mut active.progress, &reconciled)?;
        }
        let mut boundary = replay.close(&mut active.progress, &reconciled, observations)?;
        boundary.push(EventBody::RunRecovered {
            next_step: active.progress.step + 1,
            planning,
        });
        Ok(Self {
            session_id,
            run_id,
            checkpoint,
            active,
            boundary,
        })
    }
}

impl Run<'_> {
    pub fn validate_recovery(
        &self,
        recovery: &Recovery,
        compaction: &CompactionPolicy,
    ) -> Result<()> {
        ensure!(
            self.session_id == recovery.session_id,
            "recovery belongs to another session"
        );
        self.validate_checkpoint(&recovery.checkpoint, compaction)
    }

    pub fn validate_checkpoint(
        &self,
        checkpoint: &RecoveryCheckpoint,
        compaction: &CompactionPolicy,
    ) -> Result<()> {
        ensure!(
            self.recovery_key.as_deref() == Some(checkpoint.key.as_str()),
            "execution settings changed. Recover with the original policy, tools, and context settings"
        );
        self.budget.validate(self.context_window)?;
        compaction.validate()
    }

    pub async fn recover(
        &self,
        history: RunHistory,
        recovery: Recovery,
        output: Option<&dyn OutputContract>,
        compaction: &CompactionPolicy,
        allowance: &mut RunAllowance,
    ) -> Result<RunOutcome> {
        allowance.validate_for(self)?;
        self.validate_recovery(&recovery, compaction)?;
        let Recovery {
            run_id,
            checkpoint,
            active,
            boundary,
            ..
        } = recovery;
        allowance.deadline = allowance.deadline.min(
            Instant::now()
                + checkpoint
                    .time_left()
                    .min(Duration::from_secs(self.budget.wall_seconds)),
        );
        allowance.restore_operator_input(&checkpoint);
        let events: Vec<_> = boundary
            .into_iter()
            .map(|body| self.event(run_id, body))
            .collect();
        let sequences = self.journal.append_recovery(&events).await?;
        ensure!(
            sequences.len() == events.len(),
            "journal returned incomplete recovery sequences"
        );
        for (mut event, sequence) in events.into_iter().zip(sequences) {
            event.sequence = Some(sequence);
            (self.emit)(event);
        }
        self.finish(run_id, history, active, allowance, output, compaction)
            .await
    }
}
