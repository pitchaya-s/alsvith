use crate::session::{RequestStatus, TurnReceipt};
use alsvith_protocol::{QuestionSummary, ReviewSummary, TaskPhase, TaskTarget};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{
    Store, WorkspaceFilter,
    delegation::read_completed_child_response,
    questions::question_summaries,
    queue::{RECEIPT_FIELDS, observe_receipt, queued_count, read_receipt, receipt_row},
    reviews::review_summaries,
    session_exists, use_connection,
};

const CHILD_LIMIT: i64 = 64;
const CURRENT_FIRST: &str = "(status = 'running') DESC, (status = 'queued') DESC, rowid DESC";

#[derive(Clone, Copy)]
pub(crate) struct ActivityScope {
    pub parent: Uuid,
    pub task: TaskTarget,
}

impl ActivityScope {
    pub(super) fn validate(self, db: &Connection) -> Result<()> {
        let linked: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM turn_queue q
             WHERE q.request_id = ?1 AND q.session_id = ?2
               AND (q.session_id = ?3 OR (
                    json_extract(q.input, '$.delegation.parent_session') = ?3
                    AND ?3 = (SELECT json_extract(initial.input, '$.delegation.parent_session')
                              FROM turn_queue initial WHERE initial.session_id = q.session_id
                              ORDER BY initial.rowid LIMIT 1))))",
            params![
                self.task.request_id.to_string(),
                self.task.session_id.to_string(),
                self.parent.to_string()
            ],
            |row| row.get(0),
        )?;
        ensure!(
            linked,
            "the request does not belong to this conversation or a child"
        );
        Ok(())
    }
}

pub(crate) struct TaskRow {
    pub receipt: TurnReceipt,
    pub phase: TaskPhase,
}

pub(crate) struct ActivityRows {
    pub committed_through: i64,
    pub conversation_view: Option<Uuid>,
    pub queued: u32,
    pub parent: Option<TaskRow>,
    pub children: Vec<TaskRow>,
    pub reviews: Vec<ReviewSummary>,
    pub questions: Vec<QuestionSummary>,
}

impl Store {
    pub(crate) async fn active_activity_rows(
        &self,
        filter: WorkspaceFilter,
    ) -> Result<Vec<(TaskRow, Option<String>, bool)>> {
        let store = self.clone();
        use_connection(&self.reader, move |db| {
            let mut query = db.prepare(&format!(
                "SELECT {RECEIPT_FIELDS},
                        (SELECT workspace FROM sessions WHERE id = turn_queue.session_id),
                        json_extract(input, '$.delegation.parent_session') IS NOT NULL
                 FROM turn_queue WHERE rowid IN (
                     SELECT (SELECT q.rowid FROM turn_queue q WHERE q.session_id = s.id
                             AND q.status IN ('running', 'queued') ORDER BY {CURRENT_FIRST} LIMIT 1)
                     FROM sessions s WHERE (?1 OR s.workspace IS ?2)
                 ) ORDER BY {CURRENT_FIRST} LIMIT 128"
            ))?;
            let (global, workspace) = filter.parameters();
            let rows = query
                .query_map(params![global, workspace], |row| {
                    Ok((
                        receipt_row(row)?,
                        row.get::<_, Option<String>>(12)?,
                        row.get::<_, bool>(13)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut active = Vec::new();
            for (receipt, workspace, child) in rows {
                let task = observe_task(&store, db, receipt)?;
                if matches!(
                    task.receipt.status,
                    RequestStatus::Running | RequestStatus::Queued
                ) {
                    active.push((task, workspace, child));
                }
            }
            Ok(active)
        })
        .await
    }

    pub(crate) async fn activity_rows(&self, parent: Uuid) -> Result<ActivityRows> {
        let store = self.clone();
        use_connection(&self.reader, move |db| {
            ensure!(
                session_exists(db, parent)?,
                "session {parent} does not exist"
            );
            let parent_id = parent.to_string();
            let parent = db
                .query_row(
                    &format!(
                        "SELECT {RECEIPT_FIELDS} FROM turn_queue WHERE session_id = ?1
                   ORDER BY {CURRENT_FIRST} LIMIT 1"
                    ),
                    [&parent_id],
                    receipt_row,
                )
                .optional()?
                .map(|receipt| observe_task(&store, db, receipt))
                .transpose()?;
            let children = child_receipts(db, &parent_id)?
                .into_iter()
                .map(|receipt| observe_task(&store, db, receipt))
                .collect::<Result<Vec<_>>>()?;
            let mut reviews = Vec::new();
            let mut questions = Vec::new();
            for task in parent.iter().chain(&children) {
                if task.receipt.status == RequestStatus::Running && !task.receipt.cancel_requested {
                    reviews.extend(review_summaries(
                        &store,
                        db,
                        task.receipt.session_id,
                        task.receipt.request_id,
                    )?);
                    questions.extend(question_summaries(
                        &store,
                        db,
                        TaskTarget {
                            session_id: task.receipt.session_id,
                            request_id: task.receipt.request_id,
                        },
                    )?);
                }
            }
            let committed_through = db.query_row(
                "SELECT coalesce(max(seq), 0) FROM events WHERE session_id = ?1",
                [&parent_id],
                |row| row.get(0),
            )?;
            Ok(ActivityRows {
                committed_through,
                conversation_view: super::transcript::active_view(db, &parent_id)?,
                queued: queued_count(db, &parent_id)?,
                parent,
                children,
                reviews,
                questions,
            })
        })
        .await
    }

    pub(crate) async fn activity_detail(
        &self,
        scope: ActivityScope,
    ) -> Result<(TaskRow, Option<String>)> {
        let store = self.clone();
        use_connection(&self.reader, move |db| {
            scope.validate(db)?;
            let receipt =
                read_receipt(db, scope.task.request_id)?.context("request no longer exists")?;
            ensure!(
                receipt.session_id == scope.task.session_id,
                "the request's session changed"
            );
            let task = observe_task(&store, db, receipt)?;
            let answer = if task.receipt.status == RequestStatus::Completed
                && scope.task.session_id != scope.parent
            {
                Some(read_completed_child_response(db, &task.receipt)?.text)
            } else {
                None
            };
            Ok((task, answer))
        })
        .await
    }
}

fn child_receipts(db: &Connection, parent: &str) -> Result<Vec<TurnReceipt>> {
    let mut query = db.prepare(&format!(
        "SELECT {RECEIPT_FIELDS} FROM turn_queue WHERE rowid IN (
            SELECT (SELECT rowid FROM turn_queue current
                    WHERE current.session_id = initial.session_id
                      AND json_extract(current.input, '$.delegation.parent_session') = ?1
                    ORDER BY {CURRENT_FIRST} LIMIT 1)
            FROM turn_queue initial
            WHERE json_extract(initial.input, '$.delegation.parent_session') = ?1
              AND initial.session_id <> ?1
              AND initial.rowid = (SELECT min(rowid) FROM turn_queue first WHERE first.session_id = initial.session_id)
         ) ORDER BY {CURRENT_FIRST} LIMIT ?2"
    ))?;
    Ok(query
        .query_map(params![parent, CHILD_LIMIT], receipt_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

fn observe_task(store: &Store, db: &Connection, receipt: TurnReceipt) -> Result<TaskRow> {
    let receipt = observe_receipt(store, db, receipt)?;
    let mut phase = TaskPhase::Starting;
    if receipt.status == RequestStatus::Running
        && let Some(first) = receipt.first_sequence
    {
        let last: Option<(String, Option<String>)> = db
            .query_row(
                "SELECT json_extract(body, '$.event'), substr(json_extract(body, '$.name'), 1, 160)
             FROM events WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq DESC LIMIT 1",
                params![receipt.session_id.to_string(), first],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        phase = match last
            .as_ref()
            .map(|(kind, tool)| (kind.as_str(), tool.as_deref()))
        {
            Some(("model_started" | "model_request_started", _)) => TaskPhase::Model,
            Some(("tool_started", Some(tool))) => TaskPhase::Tool(tool.into()),
            Some(("question_asked", _)) => TaskPhase::Question,
            Some(("run_paused", _)) => TaskPhase::Paused,
            _ => TaskPhase::Starting,
        };
    }
    Ok(TaskRow { receipt, phase })
}
