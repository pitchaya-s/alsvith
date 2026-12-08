mod inventory;
mod plan;
mod publication;

use std::path::PathBuf;

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::{CheckpointLimits, ConfigScope, LoadedConfig},
    engine::Options,
    store::{
        Store,
        checkpoints::{CheckpointFile, NewCheckpoint},
    },
};

pub use crate::store::checkpoints::{CheckpointInfo, CheckpointRestoreState};
pub use plan::{CheckpointChange, CheckpointPreview};
pub use publication::{CheckpointReceipt, PreparedCheckpoint};

use super::{Replacement, Workspace, configure_workspace, operator_policy};
use inventory::{Inventory, regular_file};

pub struct Checkpoints<'a> {
    store: &'a Store,
    workspace: Workspace,
    key: String,
    identity: String,
    scope: ConfigScope,
    limits: CheckpointLimits,
    scan_limit: usize,
    may_restore: bool,
}

impl<'a> Checkpoints<'a> {
    pub fn open(store: &'a Store, config: &LoadedConfig, options: &Options) -> Result<Self> {
        let settings = &config.settings.workspace;
        let root = options
            .workspace
            .resolve(settings)?
            .context("select a workspace first")?;
        let policy = operator_policy(config, options, None)?;
        ensure!(
            policy.workspace_read != Rule::Deny,
            "the current policy withholds checkpoint read access"
        );
        config.scope.validate()?;
        let (mut workspace, _, _) =
            configure_workspace(&root, &settings.exclude, options.trust_project)?;
        workspace.protect_local_path(&store.directory().canonicalize()?)?;
        for source in config.scope.paths() {
            workspace.protect_local_path(source)?;
        }
        workspace.set_permissions(&policy.workspace_paths)?;
        Ok(Self {
            store,
            key: workspace
                .root()
                .to_str()
                .context("workspace path must be UTF-8")?
                .to_owned(),
            identity: workspace.identity()?,
            workspace,
            scope: config.scope.clone(),
            limits: settings.checkpoints,
            scan_limit: settings.source_scan_limit,
            may_restore: policy.workspace_edit != Rule::Deny,
        })
    }

    pub async fn list(&self, limit: u32) -> Result<Vec<CheckpointInfo>> {
        self.workspace.validate_scope()?;
        self.store
            .list_checkpoints(self.key.clone(), self.identity.clone(), limit)
            .await
    }

    pub async fn pending(&self) -> Result<Option<CheckpointRestoreState>> {
        self.store.checkpoint_pending(self.key.clone()).await
    }

    pub async fn delete(&self, id: Uuid) -> Result<()> {
        self.store
            .delete_checkpoint(
                self.store.lock_checkpoints(&self.key)?,
                id,
                self.key.clone(),
                self.identity.clone(),
            )
            .await
    }

    pub async fn abandon(&self, id: Uuid) -> Result<Uuid> {
        self.store
            .abandon_checkpoint_restore(
                self.store.lock_checkpoints(&self.key)?,
                self.key.clone(),
                id,
            )
            .await
    }

    pub async fn save(&self, name: String, cancel: CancellationToken) -> Result<CheckpointInfo> {
        let name = name.trim().to_owned();
        ensure!(
            !name.is_empty()
                && name.len() <= 160
                && !name.chars().any(crate::tools::unsafe_display_character),
            "checkpoint name must contain 1 to 160 bytes of visible text"
        );
        let lease = self.store.lock_checkpoints(&self.key)?;
        let inventory = Inventory::inspect(&self.workspace, true, self.scan_limit, &cancel).await?;
        let paths = inventory.paths;
        let workspace = self.workspace.clone();
        let limits = self.limits;
        let worker_cancel = cancel.clone();
        let worker_lease = lease.clone();
        let (paths, files) = tokio::task::spawn_blocking(move || {
            let _lease = worker_lease;
            let files = capture(&workspace, &paths, limits, &worker_cancel)?;
            Ok::<_, anyhow::Error>((paths, files))
        })
        .await
        .context("checkpoint capture worker stopped")??;
        let checked = Inventory::inspect(&self.workspace, true, self.scan_limit, &cancel).await?;
        ensure!(
            paths == checked.paths && inventory.git_head == checked.git_head,
            "workspace inventory changed during capture. Save a fresh checkpoint"
        );
        self.scope.validate()?;
        self.workspace.validate_scope()?;
        ensure!(!cancel.is_cancelled(), "checkpoint cancelled");
        self.store
            .save_checkpoint(
                lease,
                NewCheckpoint {
                    name,
                    workspace: self.key.clone(),
                    root_identity: self.identity.clone(),
                    git_head: inventory.git_head,
                    full_workspace: true,
                    files,
                },
                self.limits.max_store_bytes,
            )
            .await
    }
}

fn capture(
    workspace: &Workspace,
    paths: &[PathBuf],
    limits: CheckpointLimits,
    cancel: &CancellationToken,
) -> Result<Vec<CheckpointFile>> {
    let mut files = Vec::new();
    let mut bytes = 0usize;
    for path in paths {
        ensure!(!cancel.is_cancelled(), "checkpoint cancelled");
        if !regular_file(workspace, path)? {
            continue;
        }
        workspace.require_automatic_read(path)?;
        let file = workspace
            .read_anchored_with_limit(path, limits.max_file_bytes as usize)
            .with_context(|| format!("capture {}", path.display()))?
            .with_context(|| format!("{} disappeared during capture", path.display()))?;
        ensure!(
            file.permissions() <= 0o777,
            "{} has special permission bits",
            path.display()
        );
        let mode = file.permissions();
        bytes += file.bytes.len();
        ensure!(
            files.len() < limits.max_paths as usize && bytes <= limits.max_bytes as usize,
            "workspace checkpoint exceeds its path or byte limit"
        );
        files.push(CheckpointFile {
            path: path.clone(),
            contents: Some(Replacement {
                bytes: file.bytes,
                mode,
            }),
        });
    }
    for file in &files {
        ensure!(!cancel.is_cancelled(), "checkpoint cancelled");
        let current =
            workspace.read_anchored_with_limit(&file.path, limits.max_file_bytes as usize)?;
        ensure!(
            current.as_ref().is_some_and(|current| file
                .contents
                .as_ref()
                .is_some_and(|saved| saved.matches(current))),
            "{} changed during checkpoint capture. Save a fresh checkpoint",
            file.path.display()
        );
    }
    Ok(files)
}
