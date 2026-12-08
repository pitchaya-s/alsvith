use crate::session::{RequestStatus, TurnReceipt};
use alsvith_core::GoalReport;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::store::queue::read_receipt;

pub(crate) struct CommittedReport {
    pub request: Uuid,
    pub text: String,
}

pub(super) fn read_report(db: &Connection, receipt: &TurnReceipt) -> Result<GoalReport> {
    let last = receipt
        .last_sequence
        .context("completed goal turn has no final event")?;
    let report: String = db.query_row(
        "SELECT json_extract(body, '$.structured_output') FROM events
         WHERE session_id = ?1 AND seq = ?2 AND json_extract(body, '$.event') = 'run_finished'",
        params![receipt.session_id.to_string(), last],
        |row| row.get(0),
    )?;
    Ok(serde_json::from_str(&report)?)
}

pub(super) fn latest_committed(db: &Connection, goal: Uuid) -> Result<Option<CommittedReport>> {
    let request = db
        .query_row(
            "SELECT request_id FROM goal_turns WHERE goal_id = ?1 ORDER BY ordinal DESC LIMIT 1",
            [goal.to_string()],
            |row| super::uuid(&row.get::<_, String>(0)?, 0),
        )
        .optional()?;
    let Some(request) = request else {
        return Ok(None);
    };
    let receipt = read_receipt(db, request)?.context("latest goal turn has no receipt")?;
    ensure!(
        receipt.session_id == goal,
        "latest goal turn receipt belongs to a different session"
    );
    if receipt.status != RequestStatus::Completed {
        return Ok(None);
    }
    Ok(Some(CommittedReport {
        request,
        text: read_report(db, &receipt)?.progress,
    }))
}
