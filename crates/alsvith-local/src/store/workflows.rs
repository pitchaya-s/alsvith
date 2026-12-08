mod admit;
pub(crate) mod artifacts;
pub(in crate::store) mod branches;
mod control;

use std::collections::BTreeMap;

use alsvith_core::{Goal, ModelSpend};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use uuid::Uuid;

use super::{Store, goals, schedules::workflow_event_source};
use crate::{
    automation::AutomationEvent,
    config::workflow::{ArtifactInput, InputValue, WorkflowLimits},
};

pub(crate) use admit::PreparedWorkflow;
pub use artifacts::{ArtifactInfo, ArtifactPublication};
pub use branches::{BranchCondition, BranchVerdict};
pub use control::WorkflowControl;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    Active,
    Paused,
    NeedsAttention,
    Completed,
    Cancelled,
    Skipped,
}

impl WorkflowStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::NeedsAttention => "needs attention",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::Skipped => "skipped",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled | Self::Skipped)
    }
}

#[derive(Debug, Serialize)]
pub struct WorkflowInfo {
    pub id: Uuid,
    pub name: String,
    pub workspace: Option<String>,
    pub created_at: String,
    pub status: WorkflowStatus,
    pub task_count: u32,
    pub completed: u32,
    pub skipped: u32,
}

#[derive(Debug, Serialize)]
pub struct WorkflowRun {
    #[serde(flatten)]
    pub info: WorkflowInfo,
    pub inputs: BTreeMap<String, InputValue>,
    pub limits: WorkflowLimits,
    pub deadline_ms: Option<i64>,
    pub spent: ModelSpend,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<ArtifactInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_event: Option<AutomationEvent>,
    pub tasks: Vec<TaskRun>,
}

#[derive(Debug, Serialize)]
pub struct TaskRun {
    pub key: String,
    pub planned_after: Vec<String>,
    pub skipped: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub when: Option<BranchCondition>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, ArtifactInput>,
    pub goal: Option<Goal>,
}

#[derive(Debug, Serialize)]
pub struct WorkflowEvent {
    pub sequence: u32,
    pub action: String,
    pub recorded_at: String,
}

fn summary_query() -> String {
    format!(
        "SELECT r.id, r.name, r.workspace, r.created_at, r.state, count(t.key),
       sum(t.skipped IS NOT NULL OR b.skipped IS NOT NULL),
       sum(CASE WHEN g.status = 'completed' THEN 1 ELSE 0 END),
       sum(CASE WHEN b.skipped IS NULL AND (
                  g.status IN ('blocked', 'exhausted', 'cancelled', 'paused')
                  OR (g.status = 'awaiting_verification' AND NOT {automatic_checks})
                ) THEN 1 ELSE 0 END)
     FROM workflow_runs r JOIN workflow_tasks t ON t.run_id = r.id
     LEFT JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
     LEFT JOIN goals g ON g.id = t.goal_id",
        automatic_checks = goals::HAS_AUTOMATIC_CHECKS,
    )
}

impl Store {
    pub async fn workflow_runs(&self) -> Result<Vec<WorkflowInfo>> {
        self.read(|db| {
            let mut query = db.prepare(&format!(
                "{}
                 WHERE r.id IN (SELECT id FROM workflow_runs ORDER BY rowid DESC LIMIT 256)
                 GROUP BY r.id ORDER BY r.rowid DESC",
                summary_query()
            ))?;
            Ok(query
                .query_map([], summary)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn workflow(&self, id: Uuid) -> Result<WorkflowRun> {
        self.read(move |db| load(db, id)).await
    }

    pub async fn workflow_history(&self, id: Uuid) -> Result<Vec<WorkflowEvent>> {
        self.read(move |db| {
            let key = id.to_string();
            let mut query = db.prepare(
                "SELECT sequence, action, recorded_at FROM workflow_history WHERE run_id = ?1 ORDER BY sequence",
            )?;
            let history = query.query_map([key], |row| {
                Ok(WorkflowEvent { sequence: row.get(0)?, action: row.get(1)?, recorded_at: row.get(2)? })
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            anyhow::ensure!(!history.is_empty(), "workflow run {id} does not exist");
            Ok(history)
        }).await
    }
}

fn summary(row: &Row<'_>) -> rusqlite::Result<WorkflowInfo> {
    let task_count = row.get::<_, u32>(5)?;
    let skipped = row.get::<_, u32>(6)?;
    let completed = row.get::<_, u32>(7)?;
    let attention = row.get::<_, u32>(8)?;
    let state: String = row.get(4)?;
    let status = match state.as_str() {
        "cancelled" => WorkflowStatus::Cancelled,
        _ if task_count == skipped => WorkflowStatus::Skipped,
        _ if completed + skipped == task_count => WorkflowStatus::Completed,
        "paused" => WorkflowStatus::Paused,
        _ if attention > 0 => WorkflowStatus::NeedsAttention,
        _ => WorkflowStatus::Active,
    };
    Ok(WorkflowInfo {
        id: goals::uuid(&row.get::<_, String>(0)?, 0)?,
        name: row.get(1)?,
        workspace: row.get(2)?,
        created_at: row.get(3)?,
        status,
        task_count,
        completed,
        skipped,
    })
}

fn load(db: &Connection, id: Uuid) -> Result<WorkflowRun> {
    let key = id.to_string();
    let info = db
        .query_row(
            &format!("{} WHERE r.id = ?1 GROUP BY r.id", summary_query()),
            [&key],
            summary,
        )
        .optional()?
        .with_context(|| format!("workflow run {id} does not exist"))?;
    let (inputs, limits, deadline_ms) = db.query_row(
        "SELECT inputs, limits, deadline_ms FROM workflow_runs WHERE id = ?1",
        [&key],
        |row| Ok((goals::decode(row, 0)?, goals::decode(row, 1)?, row.get(2)?)),
    )?;
    let artifacts = artifacts::list(db, &key)?;
    let mut sources = artifacts::inputs(db, &key)?;
    let mut query = db.prepare(
        "SELECT t.key, t.planned_after, coalesce(t.skipped, b.skipped), t.goal_id,
                b.condition, json_quote(b.verdict), b.source_sha256, b.detail
         FROM workflow_tasks t LEFT JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
         WHERE t.run_id = ?1 ORDER BY t.ordinal",
    )?;
    let rows = query.query_map([key], |row| {
        Ok((
            row.get(0)?,
            goals::decode(row, 1)?,
            row.get(2)?,
            goals::optional_uuid(row, 3)?,
            branches::read_condition(row, 4)?,
        ))
    })?;
    let mut spent = ModelSpend::default();
    let mut tasks = Vec::with_capacity(info.task_count as usize);
    for row in rows {
        let (key, planned_after, skipped, goal_id, when) = row?;
        let goal = goal_id.map(|id| goals::load_goal(db, id)).transpose()?;
        if let Some(goal) = &goal {
            spent = spent.combined(goal.spent);
        }
        tasks.push(TaskRun {
            inputs: sources.remove(&key).unwrap_or_default(),
            key,
            planned_after,
            skipped,
            when,
            goal,
        });
    }
    Ok(WorkflowRun {
        info,
        inputs,
        limits,
        deadline_ms,
        spent,
        artifacts,
        source_event: workflow_event_source(db, id)?.map(|source| source.event),
        tasks,
    })
}

fn record(db: &Connection, id: Uuid, action: &str) -> Result<()> {
    db.execute(
        "INSERT INTO workflow_history (run_id, sequence, action)
         SELECT ?1, coalesce(max(sequence), 0) + 1, ?2 FROM workflow_history WHERE run_id = ?1",
        params![id.to_string(), action],
    )?;
    Ok(())
}

pub(in crate::store) fn has_unsettled_tasks(db: &Connection, run: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM workflow_runs r JOIN workflow_tasks t ON t.run_id = r.id
             JOIN goals g ON g.id = t.goal_id
             LEFT JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
             WHERE r.id = ?1 AND (
                 g.current_request IS NOT NULL
                 OR (r.state != 'cancelled' AND g.status != 'completed' AND b.skipped IS NULL)
             )
         )",
        [run],
        |row| row.get(0),
    )?)
}

pub(super) fn ensure_deletable(db: &Connection, session: &str) -> Result<()> {
    let parent: Option<String> = db
        .query_row(
            "SELECT run_id FROM workflow_tasks WHERE goal_id = ?1",
            [session],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(parent) = parent {
        bail!(
            "this session belongs to workflow {parent}. Use workflows forget after the run settles to detach it"
        );
    }
    Ok(())
}
