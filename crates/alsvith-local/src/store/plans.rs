use crate::session::{PlanLink, RequestStatus, TurnInput};
use alsvith_protocol::{PlanDraft, PlanPhase, PlanSummary, TaskTarget};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    Store,
    queue::{observe_receipt, read_receipt},
    session_exists,
};

const SUMMARY: &str = "SELECT p.request_id, p.session_id, p.previous, p.draft_sequence, p.execution,
    substr(json_extract(q.input, '$.prompt'), 1, 160), q.status, p.discarded,
    EXISTS(SELECT 1 FROM session_plans c WHERE c.previous = p.request_id AND c.draft_sequence IS NOT NULL),
    EXISTS(SELECT 1 FROM session_plans c JOIN turn_queue r ON r.request_id = c.request_id
           WHERE c.previous = p.request_id AND c.discarded = 0
               AND r.status IN ('queued', 'running', 'interrupted'))
    FROM session_plans p JOIN turn_queue q ON q.request_id = p.request_id";

impl Store {
    pub(crate) async fn list_plans(&self, session: Uuid) -> Result<Vec<PlanSummary>> {
        let store = self.clone();
        self.read(move |db| {
            ensure!(
                session_exists(db, session)?,
                "session {session} does not exist"
            );
            let mut statement = db.prepare(&format!(
                "{SUMMARY} WHERE p.session_id = ?1 AND (q.first_sequence IS NULL OR EXISTS (
                     SELECT 1 FROM conversation_events e
                     WHERE e.session_id = p.session_id AND e.seq = q.first_sequence
                 )) ORDER BY p.rowid DESC LIMIT 128"
            ))?;
            let rows = statement.query_map([session.to_string()], SummaryRow::read)?;
            rows.map(|row| row?.project(&store, db)).collect()
        })
        .await
    }

    pub(crate) async fn plan(&self, id: Uuid) -> Result<PlanDraft> {
        let store = self.clone();
        self.read(move |db| read_draft(&store, db, id)).await
    }

    pub(crate) async fn discard_plan(&self, id: Uuid) -> Result<PlanDraft> {
        let store = self.clone();
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut draft = read_draft(&store, &tx, id)?;
            ensure!(
                matches!(
                    draft.summary.phase,
                    PlanPhase::Ready
                        | PlanPhase::Interrupted
                        | PlanPhase::Unavailable
                        | PlanPhase::Discarded
                ),
                "plan {id} is {}. Settle any pending revision before discarding it",
                draft.summary.phase.label()
            );
            tx.execute(
                "UPDATE session_plans SET discarded = 1 WHERE request_id = ?1",
                [id.to_string()],
            )?;
            draft.summary.phase = PlanPhase::Discarded;
            tx.commit()?;
            Ok(draft)
        })
        .await
    }
}

pub(super) fn bind_prompt(
    store: &Store,
    db: &Connection,
    session: Uuid,
    input: &mut TurnInput,
) -> Result<Option<PlanSummary>> {
    let Some(link) = input.plan else {
        return Ok(None);
    };
    let id = link.draft();
    let draft = read_draft(store, db, id)?;
    ensure!(
        draft.summary.target.session_id == session,
        "plan {id} belongs to another conversation"
    );
    let markdown = draft.markdown.context("the plan has no saved draft")?;
    let label = match link {
        PlanLink::Revise(_) => "Plan to revise",
        PlanLink::Apply(_) => "Approved plan",
    };
    input.prompt = format!("{}\n\n{label} ({id}):\n\n{markdown}", input.prompt);
    input.validate()?;
    Ok(Some(draft.summary))
}

pub(super) fn ensure_ready(db: &Connection, draft: &PlanSummary) -> Result<()> {
    if let Some(execution) = draft.execution {
        anyhow::bail!("this plan already admitted execution request {execution}");
    }
    ensure!(
        draft.phase == PlanPhase::Ready,
        "this plan is {}",
        draft.phase.label()
    );
    let visible: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM conversation_events WHERE session_id = ?1 AND seq = ?2)",
        params![draft.target.session_id.to_string(), draft.sequence],
        |row| row.get(0),
    )?;
    ensure!(
        visible,
        "restore the conversation view containing this plan before using it"
    );
    Ok(())
}

pub(super) fn ensure_retained(db: &Connection, request: Uuid) -> Result<()> {
    let discarded: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM session_plans WHERE request_id = ?1 AND discarded = 1)",
        [request.to_string()],
        |row| row.get(0),
    )?;
    ensure!(!discarded, "the draft for request {request} was discarded");
    Ok(())
}

pub(super) fn register_turn(
    db: &Connection,
    session: &str,
    request: Uuid,
    input: &TurnInput,
) -> Result<()> {
    if let Some(PlanLink::Apply(id)) = input.plan {
        let updated = db.execute(
            "UPDATE session_plans SET execution = ?3 WHERE request_id = ?1 AND session_id = ?2",
            params![id.to_string(), session, request.to_string()],
        )?;
        ensure!(updated == 1, "the approved plan was removed");
    } else if input.planning.is_some() {
        db.execute(
            "INSERT INTO session_plans (request_id, session_id, previous) VALUES (?1, ?2, ?3)",
            params![
                request.to_string(),
                session,
                input.plan.map(|link| link.draft().to_string())
            ],
        )?;
    }
    Ok(())
}

pub(super) fn record_draft(db: &Connection, session: Uuid, run: Uuid, sequence: i64) -> Result<()> {
    db.execute(
        "UPDATE session_plans SET draft_sequence = ?3
         WHERE request_id = ?1 AND session_id = ?2 AND draft_sequence IS NULL AND discarded = 0",
        params![run.to_string(), session.to_string(), sequence],
    )?;
    Ok(())
}

fn read_draft(store: &Store, db: &Connection, id: Uuid) -> Result<PlanDraft> {
    let summary = db
        .query_row(
            &format!("{SUMMARY} WHERE p.request_id = ?1"),
            [id.to_string()],
            SummaryRow::read,
        )
        .optional()?
        .with_context(|| format!("unknown plan {id}"))?
        .project(store, db)?;
    let markdown = summary
        .sequence
        .map(|sequence| {
            db.query_row(
                "SELECT json_extract(body, '$.response.text') FROM events
             WHERE session_id = ?1 AND seq = ?2 AND json_extract(body, '$.event') = 'model_finished'
               AND json_extract(body, '$.run_id') = ?3",
                params![
                    summary.target.session_id.to_string(),
                    sequence,
                    id.to_string()
                ],
                |row| row.get(0),
            )
            .context("read the plan's committed response")
        })
        .transpose()?;
    Ok(PlanDraft { summary, markdown })
}

struct SummaryRow {
    request: String,
    session: String,
    previous: Option<String>,
    sequence: Option<i64>,
    execution: Option<String>,
    title: String,
    status: String,
    discarded: bool,
    superseded: bool,
    revising: bool,
}

impl SummaryRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            request: row.get(0)?,
            session: row.get(1)?,
            previous: row.get(2)?,
            sequence: row.get(3)?,
            execution: row.get(4)?,
            title: row.get(5)?,
            status: row.get(6)?,
            discarded: row.get(7)?,
            superseded: row.get(8)?,
            revising: row.get(9)?,
        })
    }

    fn project(self, store: &Store, db: &Connection) -> Result<PlanSummary> {
        let request_id = Uuid::parse_str(&self.request)?;
        let phase = if self.discarded {
            PlanPhase::Discarded
        } else if self.execution.is_some() {
            PlanPhase::Applied
        } else if self.superseded {
            PlanPhase::Superseded
        } else if self.revising {
            PlanPhase::Revising
        } else if self.sequence.is_some() {
            PlanPhase::Ready
        } else {
            match self.status.as_str() {
                "queued" => PlanPhase::Drafting,
                "interrupted" => PlanPhase::Interrupted,
                "running" => {
                    let receipt =
                        read_receipt(db, request_id)?.context("plan request no longer exists")?;
                    match observe_receipt(store, db, receipt)?.status {
                        RequestStatus::Running => PlanPhase::Drafting,
                        RequestStatus::Interrupted => PlanPhase::Interrupted,
                        _ => PlanPhase::Unavailable,
                    }
                }
                _ => PlanPhase::Unavailable,
            }
        };
        Ok(PlanSummary {
            target: TaskTarget {
                session_id: Uuid::parse_str(&self.session)?,
                request_id,
            },
            title: self.title,
            phase,
            previous: self.previous.as_deref().map(Uuid::parse_str).transpose()?,
            sequence: self.sequence,
            execution: self.execution.as_deref().map(Uuid::parse_str).transpose()?,
        })
    }
}
