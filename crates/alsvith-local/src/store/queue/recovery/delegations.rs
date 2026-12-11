use std::collections::{HashMap, HashSet};

use crate::session::RequestStatus;
use alsvith_core::{ActionResult, Effect, Event, EventBody};
use anyhow::{Context, Result};
use rusqlite::{Connection, params};
use uuid::Uuid;

use crate::store::{
    Store,
    delegation::read_completed_child_response,
    queue::{owned::recover_receipt, read_receipt},
};

pub(super) fn observations(
    store: &Store,
    db: &Connection,
    parent: Uuid,
    request: Uuid,
    events: &[Event],
) -> Result<HashMap<Uuid, ActionResult>> {
    let settled: HashSet<_> = events
        .iter()
        .filter_map(|event| match event.body {
            EventBody::ToolFinished { id, .. } => id,
            EventBody::EffectAcknowledged { id, .. } => Some(id),
            _ => None,
        })
        .collect();
    let mut observed = HashMap::new();
    for event in events {
        if let EventBody::ToolStarted {
            id, call_id, plan, ..
        } = &event.body
            && plan.effect == Effect::AgentDelegation
            && !settled.contains(id)
        {
            let child = Uuid::parse_str(&plan.target)
                .context("invalid delegated session in recovery journal")?;
            if let Some(outcome) = observe_child(store, db, parent, request, call_id, child)? {
                observed.insert(*id, outcome);
            }
        }
    }
    Ok(observed)
}

fn observe_child(
    store: &Store,
    db: &Connection,
    parent: Uuid,
    request: Uuid,
    call: &str,
    child: Uuid,
) -> Result<Option<ActionResult>> {
    let Some(mut receipt) = read_receipt(db, child)? else {
        return Ok(None);
    };
    let linked: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM turn_queue WHERE session_id = ?1 AND request_id = ?1
           AND json_extract(input, '$.delegation.parent_session') = ?2
           AND json_extract(input, '$.delegation.call.request_id') = ?3
           AND json_extract(input, '$.delegation.call.call_id') = ?4)",
        params![
            child.to_string(),
            parent.to_string(),
            request.to_string(),
            call
        ],
        |row| row.get(0),
    )?;
    if !linked {
        return Ok(None);
    }
    if receipt.status == RequestStatus::Running {
        let Some(_lease) = store.try_lock_session(child)? else {
            return Ok(None);
        };
        // A child can have a committed outcome even if its owner died before
        // the queue row was settled. The read snapshot never borrows a reply
        // from a later child run.
        recover_receipt(db, &mut receipt)?;
    }
    Ok(match receipt.status {
        RequestStatus::Completed => {
            let answer = read_completed_child_response(db, &receipt)?;
            Some(ActionResult::Completed {
                source: answer.source(),
                content: answer.text,
                images: Vec::new(),
            })
        }
        RequestStatus::Failed | RequestStatus::Cancelled | RequestStatus::Blocked => {
            let detail = receipt
                .detail
                .map_or_else(String::new, |detail| format!(" · {detail}"));
            Some(ActionResult::Rejected(format!(
                "child {child} {}{detail}",
                receipt.status.as_str()
            )))
        }
        _ => None,
    })
}
