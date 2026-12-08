use alsvith_core::{
    Effect, Event, EventBody, ModelSpend, Recovery, RecoveryCheckpoint, SpendingHistory,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use uuid::Uuid;

use super::delegations::observations;
use crate::store::Store;

/// The successful stages and optional unfinished stage of an admitted turn.
pub(crate) struct TurnCheckpoint {
    pub initial: RecoveryCheckpoint,
    pub completed: usize,
    pub active: Option<Recovery>,
    pub active_start: Option<i64>,
    pub children_used: u32,
    pub model_spend: ModelSpend,
}

impl TurnCheckpoint {
    pub(super) fn from_events(
        store: &Store,
        db: &Connection,
        session: Uuid,
        request: Uuid,
        mut events: Vec<Event>,
        stages: usize,
    ) -> Result<Self> {
        let start = events
            .first()
            .context("interrupted turn has no run start")?;
        ensure!(
            start.run_id == request,
            "run start does not belong to the interrupted request"
        );
        let EventBody::RunStarted {
            recovery: Some(initial),
            ..
        } = &start.body
        else {
            bail!("this turn has no recovery checkpoint");
        };
        let initial = initial.clone();
        let mut open = None;
        let mut completed = 0;
        let mut children_used = 0;
        let mut spending = SpendingHistory::default();
        for (index, event) in events.iter().enumerate() {
            ensure!(
                event.session_id == session,
                "recovery crossed a session boundary"
            );
            spending.record(event)?;
            match &event.body {
                EventBody::EffectAcknowledged { .. }
                | EventBody::WorkspaceRewound { .. }
                | EventBody::WorkspaceRedone { .. }
                | EventBody::WorkspaceRestorationsInherited { .. } => {
                    continue;
                }
                EventBody::RunStarted { .. } => {
                    ensure!(
                        open.is_none() && completed < stages,
                        "unexpected workflow stage"
                    );
                    open = Some((
                        index,
                        event.run_id,
                        event.sequence.context("stage has no sequence")?,
                    ));
                }
                body => {
                    ensure!(
                        open.is_some_and(|(_, run, _)| run == event.run_id),
                        "event belongs to a different workflow stage"
                    );
                    match body {
                        EventBody::RunFinished { outcome, .. } => {
                            ensure!(
                                outcome == "completed",
                                "the workflow already recorded a terminal outcome"
                            );
                            completed += 1;
                            open = None;
                        }
                        EventBody::ToolStarted { plan, .. }
                            if plan.effect == Effect::AgentDelegation =>
                        {
                            children_used += 1;
                        }
                        _ => {}
                    }
                }
            }
        }
        ensure!(completed < stages, "the request has already completed");
        let (active, active_start) = match open {
            Some((index, run, sequence)) => {
                let active = events.split_off(index);
                let observed = observations(store, db, session, request, &active)?;
                (
                    Some(Recovery::from_events_with_delegations(
                        session, run, active, observed,
                    )?),
                    Some(sequence),
                )
            }
            None => (None, None),
        };
        Ok(Self {
            initial,
            completed,
            active,
            active_start,
            children_used,
            model_spend: spending.spent(),
        })
    }
}
