use std::{fs::File, sync::Arc};

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Serialize;
use uuid::Uuid;

use crate::store::Store;

use super::{NewCheckpoint, collect_objects, insert};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CheckpointRestoreState {
    pub id: Uuid,
    pub target: Uuid,
    pub inverse: Uuid,
    pub prune: bool,
    pub batches: Vec<Uuid>,
}

pub(crate) struct BeginCheckpointRestore {
    pub workspace: String,
    pub target: Uuid,
    pub prune: bool,
    pub batch: Uuid,
    pub pending: Option<CheckpointRestoreState>,
    pub inverse: Option<NewCheckpoint>,
    pub storage_limit: u32,
}

pub(crate) enum RestoreSettlement {
    Completed,
    Rejected(Option<CheckpointRestoreState>),
}

impl Store {
    pub(crate) async fn checkpoint_pending(
        &self,
        workspace: String,
    ) -> Result<Option<CheckpointRestoreState>> {
        self.read(move |db| pending(db, &workspace)).await
    }

    pub(crate) async fn begin_checkpoint_restore(
        &self,
        lease: Arc<File>,
        request: BeginCheckpointRestore,
    ) -> Result<CheckpointRestoreState> {
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = request.workspace;
            let actual = pending(&tx, &key)?;
            ensure!(actual == request.pending, "pending checkpoint restore changed. Open a fresh preview");
            let state = if let Some(mut state) = actual {
                state.batches.push(request.batch);
                tx.execute(
                    "UPDATE workspace_checkpoint_restores SET batches = ?2 WHERE workspace = ?1",
                    params![key, serde_json::to_string(&state.batches)?],
                )?;
                state
            } else {
                let inverse = request.inverse.context("checkpoint restore is missing its pre-write snapshot")?;
                let saved = insert(&tx, &inverse, request.storage_limit)?;
                let state = CheckpointRestoreState {
                    id: Uuid::new_v4(),
                    target: request.target,
                    inverse: saved.id,
                    prune: request.prune,
                    batches: vec![request.batch],
                };
                tx.execute(
                    "INSERT INTO workspace_checkpoint_restores (workspace, id, target, inverse, prune, batches)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![key, state.id.to_string(), state.target.to_string(), state.inverse.to_string(),
                            state.prune, serde_json::to_string(&state.batches)?],
                )?;
                state
            };
            tx.commit()?;
            Ok(state)
        }).await
    }

    pub(crate) async fn settle_checkpoint_restore(
        &self,
        lease: Arc<File>,
        workspace: String,
        state: CheckpointRestoreState,
        outcome: RestoreSettlement,
    ) -> Result<()> {
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(pending(&tx, &workspace)?.as_ref() == Some(&state), "pending checkpoint restore changed");
            match outcome {
                RestoreSettlement::Rejected(Some(prior)) => {
                    tx.execute(
                        "UPDATE workspace_checkpoint_restores SET batches = ?2 WHERE workspace = ?1",
                        params![workspace, serde_json::to_string(&prior.batches)?],
                    )?;
                }
                outcome => {
                    tx.execute("DELETE FROM workspace_checkpoint_restores WHERE workspace = ?1", [workspace])?;
                    if matches!(outcome, RestoreSettlement::Rejected(None)) {
                        tx.execute("DELETE FROM workspace_checkpoints WHERE id = ?1", [state.inverse.to_string()])?;
                        collect_objects(&tx)?;
                    }
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn abandon_checkpoint_restore(
        &self,
        lease: Arc<File>,
        workspace: String,
        id: Uuid,
    ) -> Result<Uuid> {
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(state) = pending(&tx, &workspace)?.filter(|state| state.id == id) else {
                anyhow::bail!("checkpoint restore {id} is no longer pending in this workspace");
            };
            tx.execute(
                "DELETE FROM workspace_checkpoint_restores WHERE workspace = ?1",
                [workspace],
            )?;
            tx.commit()?;
            Ok(state.inverse)
        })
        .await
    }
}

fn pending(db: &Connection, workspace: &str) -> Result<Option<CheckpointRestoreState>> {
    let record = db.query_row(
        "SELECT id, target, inverse, prune, batches FROM workspace_checkpoint_restores WHERE workspace = ?1",
        [workspace],
        |row| Ok((
            row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?,
            row.get(3)?, row.get::<_, String>(4)?,
        )),
    ).optional()?;
    record
        .map(|(id, target, inverse, prune, batches)| {
            Ok(CheckpointRestoreState {
                id: Uuid::parse_str(&id)?,
                target: Uuid::parse_str(&target)?,
                inverse: Uuid::parse_str(&inverse)?,
                prune,
                batches: serde_json::from_str(&batches)?,
            })
        })
        .transpose()
}
