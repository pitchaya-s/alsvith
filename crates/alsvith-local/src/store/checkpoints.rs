mod restoration;

use std::{
    fs::{File, TryLockError},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, Row, Transaction, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{config::CheckpointLimits, workspace::Replacement};

use super::{Store, private_file};

pub use restoration::CheckpointRestoreState;
pub(crate) use restoration::{BeginCheckpointRestore, RestoreSettlement};

#[derive(Clone, Debug, Serialize)]
pub struct CheckpointInfo {
    pub id: Uuid,
    pub workspace: PathBuf,
    pub name: String,
    pub full_workspace: bool,
    pub git_head: Option<String>,
    pub paths: u32,
    pub bytes: u32,
    pub created_at: String,
}

pub(crate) struct CheckpointFile {
    pub path: PathBuf,
    pub contents: Option<Replacement>,
}

pub(crate) struct Checkpoint {
    pub info: CheckpointInfo,
    pub root_identity: String,
    pub files: Vec<CheckpointFile>,
}

pub(crate) struct NewCheckpoint {
    pub name: String,
    pub workspace: String,
    pub root_identity: String,
    pub git_head: Option<String>,
    pub full_workspace: bool,
    pub files: Vec<CheckpointFile>,
}

const SUMMARY: &str = "id, workspace, name, full_workspace, git_head, paths, bytes, created_at";

impl Store {
    pub(crate) fn lock_checkpoints(&self, workspace: &str) -> Result<Arc<File>> {
        let key = format!("checkpoint-{:x}", Sha256::digest(workspace.as_bytes()));
        let file = private_file(&self.directory().join("locks").join(key))?;
        match file.try_lock() {
            Ok(()) => Ok(Arc::new(file)),
            Err(TryLockError::WouldBlock) => bail!("a workspace checkpoint operation is active"),
            Err(TryLockError::Error(error)) => Err(error).context("lock workspace checkpoints"),
        }
    }

    pub(crate) async fn list_checkpoints(
        &self,
        workspace: String,
        identity: String,
        limit: u32,
    ) -> Result<Vec<CheckpointInfo>> {
        self.read(move |db| {
            let mut statement = db.prepare(&format!(
                "SELECT {SUMMARY} FROM workspace_checkpoints
                 WHERE workspace = ?1 AND root_identity = ?2 ORDER BY rowid DESC LIMIT ?3"
            ))?;
            let mut rows = statement.query(params![workspace, identity, limit])?;
            let mut checkpoints = Vec::new();
            while let Some(row) = rows.next()? {
                checkpoints.push(info(row)?);
            }
            Ok(checkpoints)
        })
        .await
    }

    pub(crate) async fn save_checkpoint(
        &self,
        lease: Arc<File>,
        checkpoint: NewCheckpoint,
        storage_limit: u32,
    ) -> Result<CheckpointInfo> {
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let saved = insert(&tx, &checkpoint, storage_limit)?;
            tx.commit()?;
            Ok(saved)
        })
        .await
    }

    pub(crate) async fn load_checkpoint(
        &self,
        id: Uuid,
        workspace: String,
        identity: String,
        limits: CheckpointLimits,
    ) -> Result<Checkpoint> {
        self.read(move |db| load(db, id, &workspace, &identity, limits))
            .await
    }

    pub(crate) async fn delete_checkpoint(
        &self,
        lease: Arc<File>,
        id: Uuid,
        workspace: String,
        identity: String,
    ) -> Result<()> {
        self.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let id = id.to_string();
            let active: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_checkpoint_restores WHERE target = ?1 OR inverse = ?1)",
                [&id],
                |row| row.get(0),
            )?;
            ensure!(!active, "checkpoint belongs to a pending restore");
            ensure!(tx.execute(
                "DELETE FROM workspace_checkpoints WHERE id = ?1 AND workspace = ?2 AND root_identity = ?3",
                params![id, workspace, identity],
            )? == 1, "checkpoint does not belong to this workspace");
            collect_objects(&tx)?;
            tx.commit()?;
            Ok(())
        }).await
    }
}

fn insert(
    tx: &Transaction<'_>,
    checkpoint: &NewCheckpoint,
    storage_limit: u32,
) -> Result<CheckpointInfo> {
    let id = Uuid::new_v4().to_string();
    let paths = u32::try_from(checkpoint.files.len())?;
    let bytes = u32::try_from(
        checkpoint
            .files
            .iter()
            .filter_map(|file| file.contents.as_ref())
            .map(|file| file.bytes.len())
            .sum::<usize>(),
    )?;
    tx.execute(
        "INSERT INTO workspace_checkpoints (id, workspace, root_identity, name, full_workspace, git_head, paths, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![id, checkpoint.workspace, checkpoint.root_identity, checkpoint.name,
                checkpoint.full_workspace, checkpoint.git_head, paths, bytes],
    )?;
    let mut object = tx.prepare(
        "INSERT INTO workspace_checkpoint_objects(digest, size, content) VALUES (?1, ?2, ?3)
         ON CONFLICT(digest) DO NOTHING",
    )?;
    let mut manifest = tx.prepare(
        "INSERT INTO workspace_checkpoint_files(checkpoint_id, path, digest, mode) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for file in &checkpoint.files {
        let mut digest = None;
        let mut mode = None;
        if let Some(contents) = &file.contents {
            let hash = format!("{:x}", Sha256::digest(&contents.bytes));
            object.execute(params![
                hash,
                u32::try_from(contents.bytes.len())?,
                contents.bytes
            ])?;
            digest = Some(hash);
            mode = Some(contents.mode);
        }
        let path = file
            .path
            .to_str()
            .context("checkpoint path must be UTF-8")?;
        manifest.execute(params![id, path, digest, mode])?;
    }
    let fits: bool = tx.query_row(
        "SELECT coalesce(sum(size), 0) <= ?1 FROM workspace_checkpoint_objects",
        [storage_limit],
        |row| row.get(0),
    )?;
    ensure!(
        fits,
        "workspace checkpoint store limit reached. Remove an unused checkpoint or raise workspace.checkpoints.max_store_bytes"
    );
    let mut statement = tx.prepare(&format!(
        "SELECT {SUMMARY} FROM workspace_checkpoints WHERE id = ?1"
    ))?;
    let mut rows = statement.query([id])?;
    info(rows.next()?.context("saved checkpoint disappeared")?)
}

fn load(
    db: &Connection,
    id: Uuid,
    workspace: &str,
    identity: &str,
    limits: CheckpointLimits,
) -> Result<Checkpoint> {
    let mut summary = db.prepare(&format!(
        "SELECT {SUMMARY}, root_identity FROM workspace_checkpoints
         WHERE id = ?1 AND workspace = ?2 AND root_identity = ?3"
    ))?;
    let mut rows = summary.query(params![id.to_string(), workspace, identity])?;
    let row = rows
        .next()?
        .context("checkpoint does not belong to this workspace directory")?;
    let info = info(row)?;
    ensure!(
        info.paths <= limits.max_paths && info.bytes <= limits.max_bytes,
        "saved checkpoint exceeds current path or byte limits"
    );
    let root_identity = row.get(8)?;
    let mut statement = db.prepare(
        "SELECT f.path, f.mode, f.digest, o.content FROM workspace_checkpoint_files f
         LEFT JOIN workspace_checkpoint_objects o ON o.digest = f.digest
         WHERE f.checkpoint_id = ?1 ORDER BY f.path",
    )?;
    let mut rows = statement.query([id.to_string()])?;
    let mut files = Vec::with_capacity(info.paths as usize);
    let mut bytes = 0usize;
    while let Some(row) = rows.next()? {
        ensure!(
            files.len() < info.paths as usize,
            "checkpoint manifest contains unexpected files"
        );
        let path = PathBuf::from(row.get::<_, String>(0)?);
        let digest: Option<String> = row.get(2)?;
        let contents = if let Some(digest) = digest {
            let content = row.get_ref(3)?.as_blob()?;
            ensure!(
                content.len() <= limits.max_file_bytes as usize,
                "{} exceeds the current checkpoint file limit",
                path.display()
            );
            bytes += content.len();
            ensure!(
                bytes <= info.bytes as usize && digest == format!("{:x}", Sha256::digest(content)),
                "checkpoint contents are damaged for {}",
                path.display()
            );
            Some(Replacement {
                bytes: content.to_vec(),
                mode: row.get(1)?,
            })
        } else {
            None
        };
        files.push(CheckpointFile { path, contents });
    }
    ensure!(
        files.len() == info.paths as usize && bytes == info.bytes as usize,
        "checkpoint manifest is incomplete"
    );
    Ok(Checkpoint {
        info,
        root_identity,
        files,
    })
}

fn info(row: &Row<'_>) -> Result<CheckpointInfo> {
    Ok(CheckpointInfo {
        id: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
        workspace: PathBuf::from(row.get::<_, String>(1)?),
        name: row.get(2)?,
        full_workspace: row.get(3)?,
        git_head: row.get(4)?,
        paths: row.get(5)?,
        bytes: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn collect_objects(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM workspace_checkpoint_objects AS o
         WHERE NOT EXISTS (SELECT 1 FROM workspace_checkpoint_files f WHERE f.digest = o.digest)",
        [],
    )?;
    Ok(())
}
