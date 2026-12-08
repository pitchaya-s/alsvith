use std::collections::BTreeMap;

use alsvith_core::GoalStatus;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use super::{
    artifacts::{CapturedOutput, validate_digest},
    record,
};
use crate::{config::workflow::ArtifactCondition, store::goals};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BranchVerdict {
    Matched,
    Different,
    Invalid,
}

impl BranchVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Different => "different",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Serialize)]
pub struct BranchCondition {
    #[serde(flatten)]
    pub condition: ArtifactCondition,
    pub verdict: Option<BranchVerdict>,
    pub source_sha256: Option<String>,
    pub detail: Option<String>,
}

pub(super) fn declare(
    db: &Connection,
    run: &str,
    task: &str,
    condition: &ArtifactCondition,
) -> Result<()> {
    db.execute(
        "INSERT INTO workflow_branches (run_id, task_key, producer, output, condition)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            run,
            task,
            condition.artifact.task,
            condition.artifact.output,
            serde_json::to_string(condition)?
        ],
    )?;
    Ok(())
}

pub(super) fn read_condition(
    row: &Row<'_>,
    column: usize,
) -> rusqlite::Result<Option<BranchCondition>> {
    if row.get::<_, Option<String>>(column)?.is_none() {
        return Ok(None);
    }
    Ok(Some(BranchCondition {
        condition: goals::decode(row, column)?,
        verdict: goals::decode(row, column + 1)?,
        source_sha256: row.get(column + 2)?,
        detail: row.get(column + 3)?,
    }))
}

struct Evaluation {
    run: Uuid,
    task: String,
    goal: Uuid,
    condition: ArtifactCondition,
}

pub(super) fn resolve(db: &Connection, goal: &str, captured: &[CapturedOutput]) -> Result<()> {
    if captured.is_empty() {
        return Ok(());
    }
    let mut query = db.prepare(
        "SELECT b.run_id, b.task_key, target.goal_id, b.condition
         FROM workflow_tasks producer
         JOIN workflow_branches b ON b.run_id = producer.run_id AND b.producer = producer.key
         JOIN workflow_tasks target ON target.run_id = b.run_id AND target.key = b.task_key
         WHERE producer.goal_id = ?1 AND b.verdict IS NULL AND b.skipped IS NULL
         ORDER BY target.ordinal",
    )?;
    let evaluations = query
        .query_map([goal], |row| {
            Ok(Evaluation {
                run: goals::uuid(&row.get::<_, String>(0)?, 0)?,
                task: row.get(1)?,
                goal: goals::uuid(&row.get::<_, String>(2)?, 2)?,
                condition: goals::decode(row, 3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let documents: BTreeMap<_, _> = captured
        .iter()
        .filter(|output| {
            evaluations
                .iter()
                .any(|evaluation| evaluation.condition.artifact.output == output.name)
        })
        .map(|output| {
            validate_digest(&output.sha256, &output.bytes)?;
            let document: Value = serde_json::from_slice(&output.bytes)?;
            Ok((output.name.as_str(), (document, output.sha256.as_str())))
        })
        .collect::<Result<_>>()?;
    for evaluation in evaluations {
        let (document, digest) = documents
            .get(evaluation.condition.artifact.output.as_str())
            .context("workflow condition has no accepted output")?;
        settle(db, evaluation, document, digest)?;
    }
    Ok(())
}

fn settle(db: &Connection, evaluation: Evaluation, document: &Value, digest: &str) -> Result<()> {
    let (verdict, detail) = match evaluation.condition.matches(document) {
        Ok(true) => (BranchVerdict::Matched, "Artifact condition matched".into()),
        Ok(false) => (
            BranchVerdict::Different,
            "Artifact condition was false".into(),
        ),
        Err(error) => (
            BranchVerdict::Invalid,
            format!("Artifact condition blocked · {error:#}"),
        ),
    };
    let changed = db.execute(
        "UPDATE workflow_branches SET verdict = ?3, source_sha256 = ?4, detail = ?5
         WHERE run_id = ?1 AND task_key = ?2 AND verdict IS NULL AND skipped IS NULL",
        params![
            evaluation.run.to_string(),
            evaluation.task,
            verdict.as_str(),
            digest,
            detail
        ],
    )?;
    if changed == 0 {
        // An earlier decision in this transaction may have skipped this branch.
        return Ok(());
    }
    match verdict {
        BranchVerdict::Matched => record(
            db,
            evaluation.run,
            &format!("{} · {detail}", evaluation.task),
        ),
        BranchVerdict::Different => skip_dependents(db, &evaluation, &detail),
        BranchVerdict::Invalid => {
            let mut goal = goals::load_goal(db, evaluation.goal)?;
            ensure!(
                goal.current_request.is_none() && goal.turns == 0,
                "workflow branch already ran"
            );
            if !goal.status.is_terminal() {
                goal.status = GoalStatus::Blocked;
                goals::save(db, &mut goal, None, &detail)?;
            }
            record(
                db,
                evaluation.run,
                &format!("{} · {detail}", evaluation.task),
            )
        }
    }
}

fn skip_dependents(db: &Connection, evaluation: &Evaluation, detail: &str) -> Result<()> {
    let run = evaluation.run.to_string();
    let mut query = db.prepare(
        "WITH RECURSIVE dependents(id) AS (
             SELECT ?1 UNION
             SELECT d.goal_id FROM goal_dependencies d
             JOIN dependents p ON d.prerequisite_id = p.id
             JOIN workflow_tasks t ON t.goal_id = d.goal_id AND t.run_id = ?2
         )
         SELECT t.key, t.goal_id FROM workflow_tasks t JOIN dependents d ON d.id = t.goal_id
         WHERE t.run_id = ?2 ORDER BY t.ordinal",
    )?;
    let tasks = query
        .query_map(params![evaluation.goal.to_string(), run], |row| {
            Ok((
                row.get::<_, String>(0)?,
                goals::uuid(&row.get::<_, String>(1)?, 1)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let upstream = format!("Prerequisite {:?} was skipped", evaluation.task);
    for (task, id) in tasks {
        let reason = if id == evaluation.goal {
            detail
        } else {
            &upstream
        };
        let changed = db.execute(
            "INSERT INTO workflow_branches (run_id, task_key, skipped) VALUES (?1, ?2, ?3)
             ON CONFLICT (run_id, task_key) DO UPDATE SET skipped = excluded.skipped
             WHERE workflow_branches.skipped IS NULL",
            params![run, task, reason],
        )?;
        if changed != 0 {
            let mut goal = goals::load_goal(db, id)?;
            ensure!(
                goal.current_request.is_none() && goal.status != GoalStatus::Completed,
                "workflow branch already has a running or accepted dependent"
            );
            if !goal.status.is_terminal() {
                goals::cancel(db, &mut goal, reason)?;
                goals::save(db, &mut goal, None, reason)?;
            }
            record(db, evaluation.run, &format!("{task} · Skipped · {reason}"))?;
        }
    }
    Ok(())
}

pub(in crate::store) fn ensure_match(db: &Connection, goal: Uuid) -> Result<()> {
    let blocked = db
        .query_row(
            "SELECT coalesce(b.skipped, b.detail, 'Awaiting the accepted output for the artifact condition')
             FROM workflow_tasks t JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
             WHERE t.goal_id = ?1 AND (b.skipped IS NOT NULL OR b.verdict IS NOT 'matched')",
            [goal.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(detail) = blocked {
        bail!("{detail}");
    }
    Ok(())
}

pub(in crate::store) fn ensure_can_resume(db: &Connection, goal: Uuid) -> Result<()> {
    let invalid = db
        .query_row(
            "SELECT b.detail FROM workflow_tasks t
             JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
             WHERE t.goal_id = ?1 AND b.verdict = 'invalid'",
            [goal.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    if let Some(detail) = invalid {
        bail!("{detail}. Fix the condition or output and start a new workflow run");
    }
    Ok(())
}

pub(in crate::store) fn require_producer(
    db: &Connection,
    goal: Uuid,
    after: &[Uuid],
) -> Result<()> {
    let producer = db
        .query_row(
            "SELECT producer.goal_id FROM workflow_tasks t
             JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
             JOIN workflow_tasks producer ON producer.run_id = b.run_id AND producer.key = b.producer
             WHERE t.goal_id = ?1",
            [goal.to_string()],
            |row| goals::optional_uuid(row, 0),
        )
        .optional()?;
    if let Some(producer) = producer {
        ensure!(
            producer.is_some_and(|id| after.contains(&id)),
            "retain the prerequisite for this task's artifact condition"
        );
    }
    Ok(())
}
