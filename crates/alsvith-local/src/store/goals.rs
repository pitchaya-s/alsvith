mod advance;
mod authority;
mod catalog;
mod control;
mod dependencies;
mod report;
mod spending;
mod verification;

use std::{
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use alsvith_core::{
    Budget, Goal, GoalEvent, GoalSchedule, GoalSpec, GoalStatus, ModelSpend, ReasoningEffort,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use uuid::Uuid;

use super::{SessionOwner, SessionPreset, Store, presets};

pub(crate) use advance::GoalWork;
pub(crate) use authority::{GoalAuthority, GoalGrant};
pub(crate) use catalog::GoalCatalog;
pub use control::GoalControl;
pub(super) use control::cancel;
pub(super) use dependencies::ensure_deletable;
pub(crate) use report::CommittedReport;
pub(crate) use verification::{Verification, VerificationEvidence, VerificationPlan};

const FIELDS: &str =
    "g.id, g.profile, g.spec, g.status, g.turns, g.current_request, g.progress, g.detail,
     g.spent, g.deadline_ms, g.authority, g.effort, s.model, s.workspace, s.scope,
     (SELECT json_group_array(json_object('id', p.id, 'status', p.status) ORDER BY p.id)
      FROM goal_dependencies d JOIN goals p ON p.id = d.prerequisite_id WHERE d.goal_id = g.id),
     (SELECT n.run_id FROM workflow_tasks n WHERE n.goal_id = g.id),
     EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)";

const GOAL_SESSIONS: &str = "goals g JOIN sessions s ON s.id = g.id";

pub(super) const HAS_AUTOMATIC_CHECKS: &str =
    "(coalesce(json_array_length(g.spec, '$.checks'), 0) > 0
      OR coalesce(json_array_length(g.spec, '$.report_checks'), 0) > 0)";

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct GoalEnvironment {
    pub scope: String,
    pub profile: String,
    pub authority: GoalAuthority,
    #[serde(skip)]
    pub local_catalog: String,
    #[serde(skip)]
    pub catalog: Option<Arc<GoalCatalog>>,
    pub model: String,
    pub workspace: Option<String>,
    pub effort: ReasoningEffort,
    pub budget: Budget,
    pub minimum_output_cost: Option<alsvith_core::Usd>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<SessionPreset>,
}

struct SavedGoal {
    view: Goal,
    scope: String,
    authority: GoalAuthority,
    effort: ReasoningEffort,
}

pub(crate) struct GoalTurn {
    pub budget: Budget,
    pub authority: GoalAuthority,
    pub deadline_ms: Option<i64>,
    pub artifact_inputs: bool,
}

impl Store {
    pub(crate) async fn create_goal(
        &self,
        spec: GoalSpec,
        schedule: GoalSchedule,
        environment: GoalEnvironment,
    ) -> Result<Goal> {
        spec.validate()?;
        let id = Uuid::new_v4();
        let deadline_ms = deadline(now_ms()?, spec.max_seconds)?;
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let goal = insert(&tx, id, &spec, schedule, &environment, deadline_ms)?;
            tx.commit()?;
            Ok(goal)
        })
        .await
    }

    pub async fn goal(&self, id: Uuid) -> Result<Goal> {
        self.read(move |db| Ok(load(db, id)?.view)).await
    }

    pub async fn goals(&self, ready: bool) -> Result<Vec<Goal>> {
        self.read(move |db| {
            let unfinished = dependencies::UNFINISHED;
            let mut query = db.prepare(&format!(
                "SELECT {FIELDS} FROM {GOAL_SESSIONS}
                 WHERE NOT ?1 OR (
                    g.status = 'active' AND g.current_request IS NULL
                    AND g.turns < json_extract(g.spec, '$.max_turns')
                    AND (g.deadline_ms IS NULL OR g.deadline_ms > ?2)
                    AND NOT EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)
                    AND NOT EXISTS {unfinished}
                    AND NOT EXISTS (SELECT 1 FROM turn_queue q WHERE q.session_id = g.id AND q.status = 'queued')
                    AND NOT EXISTS (SELECT 1 FROM pending_effects p WHERE p.session_id = g.id)
                 )
                 ORDER BY g.priority DESC, g.rowid LIMIT 256"
            ))?;
            let goals = query
                .query_map(params![ready, now_ms()?], row)?
                .map(|goal| goal.map(|goal| goal.view))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(goals)
        })
        .await
    }

    pub async fn goal_history(&self, id: Uuid) -> Result<Vec<GoalEvent>> {
        self.read(move |db| {
            load(db, id)?;
            let mut query = db.prepare(
                "SELECT sequence, status, request_id, detail, recorded_at FROM goal_history
                 WHERE goal_id = ?1 ORDER BY sequence",
            )?;
            let events = query
                .query_map([id.to_string()], |row| {
                    Ok(GoalEvent {
                        sequence: row.get(0)?,
                        status: decode_status(row, 1)?,
                        request: optional_uuid(row, 2)?,
                        detail: row.get(3)?,
                        recorded_at: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(events)
        })
        .await
    }
}

pub(super) fn insert(
    db: &Connection,
    id: Uuid,
    spec: &GoalSpec,
    schedule: GoalSchedule,
    environment: &GoalEnvironment,
    deadline_ms: Option<i64>,
) -> Result<Goal> {
    let status = if schedule.paused {
        GoalStatus::Paused
    } else {
        GoalStatus::Active
    };
    db.execute(
        "INSERT INTO sessions (id, scope, model, workspace) VALUES (?1, ?2, ?3, ?4)",
        params![
            id.to_string(),
            environment.scope,
            environment.model,
            environment.workspace
        ],
    )?;
    db.execute(
        "INSERT INTO goals (id, profile, authority, spec, effort, status, spent, deadline_ms, priority)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![id.to_string(), environment.profile, serde_json::to_string(&environment.authority)?,
            serde_json::to_string(spec)?, serde_json::to_string(&environment.effort)?,
            status.as_str(), serde_json::to_string(&ModelSpend::default())?,
            deadline_ms, spec.priority],
    )?;
    if let Some(preset) = &environment.preset {
        presets::write(db, &id.to_string(), preset)?;
    }
    if !schedule.after.is_empty() {
        dependencies::replace(db, id, &schedule.after)?;
    }
    let mut goal = load(db, id)?.view;
    let detail = if schedule.paused {
        "Goal created paused"
    } else {
        "Goal created"
    };
    save(db, &mut goal, None, detail)?;
    Ok(goal)
}

impl SessionOwner<'_> {
    pub(crate) async fn goal_turn(&self, request: Uuid) -> Result<Option<GoalTurn>> {
        let session = self.id.to_string();
        self.store
            .read(move |db| {
                Ok(db
                    .query_row(
                        "SELECT t.budget, g.authority, g.deadline_ms, EXISTS (
                            SELECT 1 FROM workflow_tasks n JOIN workflow_inputs i
                            ON i.run_id = n.run_id AND i.task_key = n.key WHERE n.goal_id = g.id
                         ) FROM goal_turns t
                 JOIN goals g ON t.goal_id = g.id WHERE t.request_id = ?1 AND g.id = ?2",
                        params![request.to_string(), session],
                        |row| {
                            Ok(GoalTurn {
                                budget: decode(row, 0)?,
                                authority: GoalAuthority::from_row(row, 1)?,
                                deadline_ms: row.get(2)?,
                                artifact_inputs: row.get(3)?,
                            })
                        },
                    )
                    .optional()?)
            })
            .await
    }
}

pub(in crate::store) fn is_goal_session(db: &Connection, session: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM goals WHERE id = ?1)",
        [session],
        |row| row.get(0),
    )?)
}

pub(super) fn claimable_request_sql() -> String {
    let unfinished = dependencies::UNFINISHED;
    format!(
        "NOT EXISTS (SELECT 1 FROM goals g WHERE g.id = q.session_id AND (
             g.status <> 'active' OR g.current_request IS NOT q.request_id
             OR NOT EXISTS (
                 SELECT 1 FROM goal_turns t WHERE t.goal_id = g.id AND t.request_id = q.request_id
             )
             OR EXISTS {unfinished}
             OR EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)
         ))"
    )
}

// Called in the queue's claim transaction, including claims after a crash.
pub(in crate::store) fn permits_claim(db: &Connection, request: &str) -> Result<bool> {
    let permits = claimable_request_sql();
    Ok(db.query_row(
        &format!("SELECT {permits} FROM turn_queue q WHERE q.request_id = ?1"),
        [request],
        |row| row.get(0),
    )?)
}

pub(crate) fn remaining(deadline_ms: i64) -> Duration {
    let duration = deadline_ms.saturating_sub(now_ms().unwrap_or(i64::MAX));
    Duration::from_millis(u64::try_from(duration).unwrap_or_default())
}

pub(super) fn deadline(started_ms: i64, seconds: Option<u64>) -> Result<Option<i64>> {
    seconds
        .map(|seconds| {
            let budget: i64 = seconds
                .checked_mul(1000)
                .context("invalid goal duration")?
                .try_into()?;
            started_ms
                .checked_add(budget)
                .context("invalid goal deadline")
        })
        .transpose()
}

pub(super) fn now_ms() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

fn row(row: &Row<'_>) -> rusqlite::Result<SavedGoal> {
    Ok(SavedGoal {
        view: Goal {
            id: uuid(&row.get::<_, String>(0)?, 0)?,
            profile: row.get(1)?,
            model: row.get(12)?,
            workspace: row.get(13)?,
            spec: decode(row, 2)?,
            status: decode_status(row, 3)?,
            workflow: optional_uuid(row, 16)?,
            workflow_paused: row.get(17)?,
            prerequisites: decode(row, 15)?,
            turns: row.get(4)?,
            current_request: optional_uuid(row, 5)?,
            progress: row.get(6)?,
            detail: row.get(7)?,
            spent: decode(row, 8)?,
            deadline_ms: row.get(9)?,
        },
        scope: row.get(14)?,
        authority: GoalAuthority::from_row(row, 10)?,
        effort: decode(row, 11)?,
    })
}

pub(super) fn decode<T: DeserializeOwned>(row: &Row<'_>, col: usize) -> rusqlite::Result<T> {
    serde_json::from_str(row.get_ref(col)?.as_str()?).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(error))
    })
}

fn decode_status(row: &Row<'_>, col: usize) -> rusqlite::Result<GoalStatus> {
    serde_json::from_value(serde_json::Value::String(row.get(col)?)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(error))
    })
}

pub(super) fn uuid(text: &str, col: usize) -> rusqlite::Result<Uuid> {
    Uuid::parse_str(text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(error))
    })
}

pub(super) fn optional_uuid(row: &Row<'_>, col: usize) -> rusqlite::Result<Option<Uuid>> {
    row.get::<_, Option<String>>(col)?
        .map(|text| uuid(&text, col))
        .transpose()
}

fn load(db: &Connection, id: Uuid) -> Result<SavedGoal> {
    load_optional(db, id)?.with_context(|| format!("goal {id} does not exist"))
}

pub(super) fn load_goal(db: &Connection, id: Uuid) -> Result<Goal> {
    Ok(load(db, id)?.view)
}

fn load_optional(db: &Connection, id: Uuid) -> Result<Option<SavedGoal>> {
    Ok(db
        .query_row(
            &format!("SELECT {FIELDS} FROM {GOAL_SESSIONS} WHERE g.id = ?1"),
            [id.to_string()],
            row,
        )
        .optional()?)
}

// The transition, spent usage and history share the caller's write transaction.
pub(super) fn save(
    db: &Connection,
    goal: &mut Goal,
    request: Option<Uuid>,
    detail: &str,
) -> Result<()> {
    goal.detail = Some(detail.into());
    let key = goal.id.to_string();
    db.execute(
        "UPDATE goals SET status = ?2, turns = ?3, current_request = ?4, progress = ?5,
          detail = ?6, spent = ?7 WHERE id = ?1",
        params![
            key,
            goal.status.as_str(),
            goal.turns,
            goal.current_request.map(|id| id.to_string()),
            goal.progress,
            detail,
            serde_json::to_string(&goal.spent)?
        ],
    )?;
    db.execute(
        "INSERT INTO goal_history (goal_id, sequence, status, request_id, detail)
         SELECT ?1, coalesce(max(sequence), 0) + 1, ?2, ?3, ?4 FROM goal_history WHERE goal_id = ?1",
        params![key, goal.status.as_str(), request.map(|id| id.to_string()), detail],
    )?;
    Ok(())
}

fn verify_note(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 16 * 1024,
        "evidence needs 1 to 16384 bytes"
    );
    Ok(())
}
