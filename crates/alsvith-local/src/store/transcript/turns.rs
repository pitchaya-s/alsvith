use alsvith_core::{Event, EventBody};
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use serde::Serialize;
use uuid::Uuid;

use crate::session::{history::TurnHistory, user_prompt};

#[derive(Clone, Debug, Serialize)]
pub struct ForkPoint {
    pub sequence: i64,
    pub prompt: String,
    pub outcome: String,
}

pub(in crate::store) struct SettledTurn {
    pub(in crate::store) run_id: Uuid,
    pub(in crate::store) start: i64,
    pub(in crate::store) end: i64,
    pub(in crate::store) planning: bool,
    pub(in crate::store) point: ForkPoint,
}

pub(in crate::store) fn settled_turns(
    database: &Connection,
    source: Uuid,
    through: Option<i64>,
) -> Result<Vec<SettledTurn>> {
    collect_turns(database, source, through.unwrap_or(i64::MAX), None)
}

pub(super) fn turns_in_view(
    database: &Connection,
    source: Uuid,
    view: Uuid,
    through: i64,
) -> Result<Vec<SettledTurn>> {
    collect_turns(database, source, through, Some(view))
}

fn collect_turns(
    database: &Connection,
    source: Uuid,
    through: i64,
    archived_view: Option<Uuid>,
) -> Result<Vec<SettledTurn>> {
    let mut statement = if archived_view.is_some() {
        database.prepare(
            "SELECT e.seq, e.body FROM events e WHERE e.session_id = ?1 AND e.seq <= ?2
             AND e.seq > coalesce((
                 SELECT g.last FROM conversation_view_gaps g
                 WHERE g.view_id = ?3 AND g.first <= e.seq ORDER BY g.first DESC LIMIT 1
             ), 0) ORDER BY e.seq",
        )?
    } else {
        database.prepare(
            "SELECT seq, body FROM conversation_events
             WHERE session_id = ?1 AND seq <= ?2 ORDER BY seq",
        )?
    };
    let key = source.to_string();
    let mut rows = if let Some(view) = archived_view {
        statement.query(params![key, through, view.to_string()])?
    } else {
        statement.query(params![key, through])?
    };
    let mut turns = Vec::new();
    let mut run_start = None;
    let mut turn = None::<Turn>;
    while let Some(row) = rows.next()? {
        let sequence = row.get(0)?;
        let event: Event = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
        ensure!(
            event.session_id == source && event.sequence == Some(sequence),
            "invalid event envelope at sequence {sequence} in session {source}"
        );
        let preceding_start = run_start.take();
        match event.body {
            EventBody::RunStarted { planning, .. } => {
                turn = None;
                run_start = Some((event.run_id, sequence, planning));
            }
            EventBody::UserMessage { text, .. } => {
                let (start, planning) = preceding_start
                    .filter(|(run_id, _, _)| *run_id == event.run_id)
                    .map_or((sequence, false), |(_, start, planning)| (start, planning));
                turn = Some(Turn::new(event.run_id, start, sequence, planning, &text));
            }
            EventBody::RunFinished { outcome, .. } => {
                if let Some(turn) = turn.take()
                    && turn.run_id == event.run_id
                    && turn.valid
                    && turn.history.is_settled()
                    && outcome != "needs_reconciliation"
                {
                    turns.push(SettledTurn {
                        run_id: turn.run_id,
                        start: turn.start,
                        end: sequence,
                        planning: turn.planning,
                        point: ForkPoint {
                            sequence: turn.prompt_sequence,
                            prompt: turn.prompt,
                            outcome,
                        },
                    });
                }
            }
            EventBody::ConversationRevised { .. }
            | EventBody::EffectAcknowledged { .. }
            | EventBody::WorkspaceRewound { .. }
            | EventBody::WorkspaceRedone { .. }
            | EventBody::WorkspaceRestorationsInherited { .. } => {}
            body => {
                if let Some(turn) = &mut turn {
                    turn.valid =
                        turn.valid && turn.run_id == event.run_id && turn.history.record(&body);
                }
            }
        }
    }
    Ok(turns)
}

struct Turn {
    run_id: Uuid,
    start: i64,
    prompt_sequence: i64,
    planning: bool,
    prompt: String,
    history: TurnHistory,
    valid: bool,
}

impl Turn {
    fn new(run_id: Uuid, start: i64, prompt_sequence: i64, planning: bool, text: &str) -> Self {
        let line = user_prompt(text)
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("");
        let prompt = line[..line.floor_char_boundary(line.len().min(200))].to_owned();
        Self {
            run_id,
            start,
            prompt_sequence,
            planning,
            prompt,
            history: TurnHistory::default(),
            valid: true,
        }
    }
}
