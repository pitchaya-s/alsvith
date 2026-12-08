use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    config::workflow::{ArtifactInput, ArtifactKind, PlannedTask},
    store::{SessionOwner, Store, goals},
};

#[derive(Clone, Debug, Serialize)]
pub struct ArtifactInfo {
    pub task: String,
    pub name: String,
    pub path: PathBuf,
    #[serde(rename = "type")]
    pub kind: ArtifactKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skipped: Option<String>,
    pub publication: Option<ArtifactPublication>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ArtifactPublication {
    pub sha256: String,
    pub size: u32,
    pub recorded_at: String,
}

pub(crate) struct OutputDeclaration {
    pub name: String,
    pub path: PathBuf,
    pub kind: ArtifactKind,
    pub consumed: bool,
}

pub(crate) struct CapturedOutput {
    pub name: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

pub(crate) struct ArtifactAttachment {
    pub name: String,
    pub producer: String,
    pub output: String,
    pub path: PathBuf,
    pub sha256: String,
    pub content: String,
}

const INPUTS_FOR_GOAL: &str = "FROM workflow_tasks consumer
     JOIN workflow_inputs i ON i.run_id = consumer.run_id AND i.task_key = consumer.key
     JOIN workflow_outputs o ON o.run_id = i.run_id AND o.task_key = i.producer
                            AND o.name = i.output
     JOIN workflow_tasks producer ON producer.run_id = i.run_id AND producer.key = i.producer
     WHERE consumer.goal_id = ?1";

pub(super) fn declare(db: &Connection, run: &str, task: &PlannedTask) -> Result<()> {
    for (name, output) in &task.outputs {
        let path = output
            .path
            .to_str()
            .context("output paths need UTF-8 text")?;
        db.execute(
            "INSERT INTO workflow_outputs (run_id, task_key, name, path, kind)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run, task.key, name, path, output.kind.as_str()],
        )?;
    }
    for (name, input) in &task.inputs {
        db.execute(
            "INSERT INTO workflow_inputs (run_id, task_key, name, producer, output)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![run, task.key, name, input.task, input.output],
        )?;
    }
    Ok(())
}

impl Store {
    pub(crate) async fn goal_artifact_paths(&self, id: Uuid) -> Result<Vec<PathBuf>> {
        self.read(move |db| {
            let id = id.to_string();
            let mut query = db.prepare(&format!(
                "SELECT o.path {INPUTS_FOR_GOAL}
                 UNION
                 SELECT o.path FROM workflow_outputs o JOIN workflow_tasks t
                 ON t.run_id = o.run_id AND t.key = o.task_key WHERE t.goal_id = ?1"
            ))?;
            Ok(query
                .query_map([id], |row| row.get::<_, String>(0).map(PathBuf::from))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn workflow_artifacts(&self, id: Uuid) -> Result<Vec<ArtifactInfo>> {
        self.read(move |db| {
            let key = id.to_string();
            let present: bool = db.query_row(
                "SELECT EXISTS (SELECT 1 FROM workflow_runs WHERE id = ?1)",
                [&key],
                |row| row.get(0),
            )?;
            ensure!(present, "workflow run {id} does not exist");
            list(db, &key)
        })
        .await
    }

    pub async fn workflow_artifact(&self, id: Uuid, task: String, name: String) -> Result<Vec<u8>> {
        self.read(move |db| {
            let found = db
                .query_row(
                    "SELECT o.sha256, o.bytes, coalesce(t.skipped, b.skipped), g.status
                 FROM workflow_outputs o JOIN workflow_tasks t
                   ON t.run_id = o.run_id AND t.key = o.task_key
                 LEFT JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
                 LEFT JOIN goals g ON g.id = t.goal_id
                 WHERE o.run_id = ?1 AND o.task_key = ?2 AND o.name = ?3",
                    params![id.to_string(), task, name],
                    |row| {
                        Ok((
                            row.get::<_, Option<String>>(0)?,
                            row.get::<_, Option<Vec<u8>>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                            row.get::<_, Option<String>>(3)?,
                        ))
                    },
                )
                .optional()?;
            let (sha256, bytes, skipped, status) =
                found.with_context(|| format!("unknown workflow artifact {task}.{name}"))?;
            if let Some(reason) = skipped {
                anyhow::bail!("workflow artifact {task}.{name} was skipped · {reason}");
            }
            ensure!(
                status.as_deref() == Some("completed"),
                "workflow artifact {task}.{name} is awaiting acceptance"
            );
            let (sha256, bytes) = sha256.zip(bytes).with_context(|| {
                format!("workflow artifact {task}.{name} is awaiting acceptance")
            })?;
            validate_digest(&sha256, &bytes)?;
            Ok(bytes)
        })
        .await
    }
}

impl SessionOwner<'_> {
    pub(crate) async fn workflow_attachments(&self) -> Result<Vec<ArtifactAttachment>> {
        let goal = self.id.to_string();
        self.store
            .read(move |db| {
                let mut query = db.prepare(&format!(
                    "SELECT i.name, i.producer, i.output, o.path, o.sha256, o.bytes,
                        (SELECT g.status FROM goals g WHERE g.id = producer.goal_id)
                 {INPUTS_FOR_GOAL} ORDER BY i.name"
                ))?;
                let rows = query.query_map([goal], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<Vec<u8>>>(5)?,
                        row.get::<_, Option<String>>(6)?,
                    ))
                })?;
                let mut attachments = Vec::new();
                for row in rows {
                    let (name, producer, output, path, sha256, bytes, status) = row?;
                    ensure!(
                        status.as_deref() == Some("completed"),
                        "workflow input {name} awaits acceptance of {producer}"
                    );
                    let (sha256, bytes) = sha256.zip(bytes).with_context(|| {
                        format!("accepted artifact {producer}.{output} is unavailable")
                    })?;
                    validate_digest(&sha256, &bytes)?;
                    let content =
                        String::from_utf8(bytes).context("workflow attachments need UTF-8 text")?;
                    attachments.push(ArtifactAttachment {
                        name,
                        producer,
                        output,
                        path: path.into(),
                        sha256,
                        content,
                    });
                }
                Ok(attachments)
            })
            .await
    }
}

pub(in crate::store) fn has_outputs(db: &Connection, goal: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM workflow_outputs o JOIN workflow_tasks t
         ON t.run_id = o.run_id AND t.key = o.task_key WHERE t.goal_id = ?1)",
        [goal],
        |row| row.get(0),
    )?)
}

pub(in crate::store) fn outputs(db: &Connection, goal: &str) -> Result<Vec<OutputDeclaration>> {
    let mut query = db.prepare(
        "SELECT o.name, o.path, o.kind, EXISTS (
            SELECT 1 FROM workflow_inputs i JOIN workflow_tasks c
            ON c.run_id = i.run_id AND c.key = i.task_key
            LEFT JOIN workflow_branches b ON b.run_id = c.run_id AND b.task_key = c.key
            WHERE i.run_id = o.run_id AND i.producer = o.task_key AND i.output = o.name
              AND c.goal_id IS NOT NULL AND b.skipped IS NULL
         )
         FROM workflow_outputs o JOIN workflow_tasks t
         ON t.run_id = o.run_id AND t.key = o.task_key WHERE t.goal_id = ?1
         ORDER BY o.name",
    )?;
    Ok(query
        .query_map([goal], |row| {
            Ok(OutputDeclaration {
                name: row.get(0)?,
                path: row.get::<_, String>(1)?.into(),
                kind: decode_kind(row, 2)?,
                consumed: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(in crate::store) fn publish(
    db: &Connection,
    goal: &str,
    captured: &[CapturedOutput],
) -> Result<()> {
    let expected = outputs(db, goal)?;
    ensure!(
        expected.len() == captured.len(),
        "goal verification did not capture each workflow output"
    );
    for output in captured {
        let changed = db.execute(
            "UPDATE workflow_outputs SET sha256 = ?3, bytes = ?4, published_at = CURRENT_TIMESTAMP
             WHERE (run_id, task_key) IN (SELECT run_id, key FROM workflow_tasks WHERE goal_id = ?1)
               AND name = ?2 AND sha256 IS NULL",
            params![goal, output.name, output.sha256, output.bytes],
        )?;
        ensure!(
            changed == 1,
            "workflow output {:?} is unavailable for publication",
            output.name
        );
    }
    super::branches::resolve(db, goal, captured)
}

pub(in crate::store) fn require_producers(
    db: &Connection,
    goal: Uuid,
    after: &[Uuid],
) -> Result<()> {
    let mut query = db.prepare(&format!(
        "SELECT producer.goal_id, i.name {INPUTS_FOR_GOAL}"
    ))?;
    let rows = query.query_map([goal.to_string()], |row| {
        Ok((goals::optional_uuid(row, 0)?, row.get::<_, String>(1)?))
    })?;
    for row in rows {
        let (producer, name) = row?;
        ensure!(
            producer.is_some_and(|id| after.contains(&id)),
            "retain the prerequisite for workflow input {name:?}"
        );
    }
    Ok(())
}

pub(super) fn list(db: &Connection, run: &str) -> Result<Vec<ArtifactInfo>> {
    let mut query = db.prepare(
        "SELECT o.task_key, o.name, o.path, o.kind, o.sha256, length(o.bytes), o.published_at,
                coalesce(t.skipped, b.skipped)
         FROM workflow_outputs o JOIN workflow_tasks t
           ON t.run_id = o.run_id AND t.key = o.task_key
         LEFT JOIN workflow_branches b ON b.run_id = t.run_id AND b.task_key = t.key
         WHERE o.run_id = ?1 ORDER BY o.task_key, o.name",
    )?;
    Ok(query
        .query_map([run], |row| {
            let publication = row
                .get::<_, Option<String>>(4)?
                .map(|sha256| {
                    Ok::<_, rusqlite::Error>(ArtifactPublication {
                        sha256,
                        size: row.get(5)?,
                        recorded_at: row.get(6)?,
                    })
                })
                .transpose()?;
            Ok(ArtifactInfo {
                task: row.get(0)?,
                name: row.get(1)?,
                path: row.get::<_, String>(2)?.into(),
                kind: decode_kind(row, 3)?,
                skipped: row.get(7)?,
                publication,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(super) fn inputs(
    db: &Connection,
    run: &str,
) -> Result<BTreeMap<String, BTreeMap<String, ArtifactInput>>> {
    let mut query = db.prepare(
        "SELECT task_key, name, producer, output FROM workflow_inputs WHERE run_id = ?1",
    )?;
    let rows = query.query_map([run], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get(1)?,
            ArtifactInput {
                task: row.get(2)?,
                output: row.get(3)?,
            },
        ))
    })?;
    let mut tasks: BTreeMap<String, BTreeMap<String, ArtifactInput>> = BTreeMap::new();
    for row in rows {
        let (task, name, input) = row?;
        tasks.entry(task).or_default().insert(name, input);
    }
    Ok(tasks)
}

fn decode_kind(row: &Row<'_>, col: usize) -> rusqlite::Result<ArtifactKind> {
    let kind: String = row.get(col)?;
    serde_json::from_value(serde_json::Value::String(kind)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(col, Type::Text, Box::new(error))
    })
}

pub(super) fn validate_digest(expected: &str, bytes: &[u8]) -> Result<()> {
    ensure!(
        format!("{:x}", Sha256::digest(bytes)) == expected,
        "workflow artifact failed its SHA-256 integrity check"
    );
    Ok(())
}
