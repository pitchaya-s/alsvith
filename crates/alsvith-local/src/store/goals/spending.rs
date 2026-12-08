use crate::session::TurnReceipt;
use alsvith_core::{Effect, Event, EventBody, ModelSpend, SpendingHistory};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, params};
use uuid::Uuid;

pub(super) fn request_spend(db: &Connection, receipt: &TurnReceipt) -> Result<ModelSpend> {
    let Some(first) = receipt.first_sequence else {
        return Ok(ModelSpend::default());
    };
    let last = receipt
        .last_sequence
        .context("settled goal turn has no final sequence")?;
    let mut spending = SpendingHistory::default();
    let mut children = Vec::new();
    visit_usage(db, receipt.session_id, first, last, |event| {
        if let EventBody::ToolStarted { plan, .. } = &event.body
            && plan.effect == Effect::AgentDelegation
        {
            children.push(
                Uuid::parse_str(&plan.target)
                    .context("invalid delegated session in goal history")?,
            );
        }
        spending.record(&event)
    })?;
    let mut total = spending.spent();
    for child in children {
        let belongs: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM turn_queue WHERE session_id = ?1 AND request_id = ?1
                AND json_extract(input, '$.delegation.parent_session') = ?2)",
            params![child.to_string(), receipt.session_id.to_string()],
            |row| row.get(0),
        )?;
        ensure!(
            belongs,
            "cannot verify spending for delegated session {child}"
        );
        let mut spending = SpendingHistory::default();
        visit_usage(db, child, 0, i64::MAX, |event| {
            if event.run_id == child {
                spending.record(&event)?;
            }
            Ok(())
        })?;
        total = total.combined(spending.spent());
    }
    Ok(total)
}

fn visit_usage(
    db: &Connection,
    session: Uuid,
    first: i64,
    last: i64,
    mut record: impl FnMut(Event) -> Result<()>,
) -> Result<()> {
    let mut query = db.prepare(
        "SELECT body FROM events WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3
         AND (json_extract(body, '$.event') IN ('model_request_started', 'model_request_finished')
              OR (json_extract(body, '$.event') = 'tool_started'
                  AND json_extract(body, '$.plan.effect') = 'agent_delegation'))
         ORDER BY seq",
    )?;
    let mut rows = query.query(params![session.to_string(), first, last])?;
    while let Some(row) = rows.next()? {
        record(serde_json::from_str(row.get_ref(0)?.as_str()?)?)?;
    }
    Ok(())
}
