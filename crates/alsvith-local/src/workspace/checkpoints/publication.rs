use std::{fs::File, path::PathBuf, sync::Arc};

#[cfg(unix)]
use std::collections::BTreeSet;

use alsvith_core::ActionResult;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::ConfigScope,
    store::checkpoints::{BeginCheckpointRestore, RestoreSettlement},
    workspace::{EditBatch, Workspace},
};

use super::{
    CheckpointPreview, Checkpoints,
    inventory::Inventory,
    plan::{self, Inputs, Plan},
};

#[derive(Serialize)]
pub struct CheckpointReceipt {
    pub checkpoint: Uuid,
    pub operation: Option<Uuid>,
    pub preserved: Option<Uuid>,
    pub changes: usize,
    pub recovery_files: Vec<PathBuf>,
}

pub struct PreparedCheckpoint<'a> {
    access: Checkpoints<'a>,
    lease: Arc<File>,
    plan: Plan,
}

impl<'a> Checkpoints<'a> {
    pub async fn prepare(
        self,
        checkpoint: Uuid,
        prune: bool,
        cancel: CancellationToken,
    ) -> Result<PreparedCheckpoint<'a>> {
        ensure!(
            self.may_restore,
            "the current policy withholds workspace checkpoint restoration"
        );
        ensure!(
            self.workspace.edit_supported(),
            "workspace checkpoint restore is unavailable on this platform"
        );
        let lease = self.store.lock_checkpoints(&self.key)?;
        let pending = self.pending().await?;
        let prune = if let Some(pending) = &pending {
            ensure!(
                pending.target == checkpoint,
                "checkpoint restore {} is pending. Resume with alsvth checkpoints restore {}",
                pending.id,
                pending.target,
            );
            ensure!(
                !prune || pending.prune,
                "a pending restore keeps its original pruning choice"
            );
            pending.prune
        } else {
            prune
        };
        let target = self
            .store
            .load_checkpoint(
                checkpoint,
                self.key.clone(),
                self.identity.clone(),
                self.limits,
            )
            .await?;
        let inverse = if let Some(pending) = &pending {
            Some(
                self.store
                    .load_checkpoint(
                        pending.inverse,
                        self.key.clone(),
                        self.identity.clone(),
                        self.limits,
                    )
                    .await?,
            )
        } else {
            None
        };
        let inventory = Inventory::inspect(
            &self.workspace,
            prune && pending.is_none(),
            self.scan_limit,
            &cancel,
        )
        .await?;
        let workspace = self.workspace.clone();
        let limits = self.limits;
        let scope = self.scope.clone();
        let worker_lease = lease.clone();
        let plan = tokio::task::spawn_blocking(move || {
            let _lease = worker_lease;
            scope.validate()?;
            plan::inspect(
                &workspace,
                Inputs {
                    target,
                    inverse,
                    pending,
                    prune,
                    inventory,
                    limits,
                },
                &cancel,
            )
        })
        .await
        .context("checkpoint planning worker stopped")??;
        Ok(PreparedCheckpoint {
            access: self,
            lease,
            plan,
        })
    }
}

impl PreparedCheckpoint<'_> {
    pub fn preview(&self) -> &CheckpointPreview {
        &self.plan.preview
    }

    pub fn into_preview(self) -> CheckpointPreview {
        self.plan.preview
    }

    pub async fn apply(
        self,
        confirmation: &str,
        cancel: CancellationToken,
    ) -> Result<CheckpointReceipt> {
        let Self {
            access,
            lease,
            plan,
        } = self;
        let preview = &plan.preview;
        ensure!(
            confirmation == preview.confirmation,
            "checkpoint preview changed or the confirmation is incorrect. Review a fresh diff"
        );
        let inventory =
            Inventory::inspect(&access.workspace, false, access.scan_limit, &cancel).await?;
        ensure!(
            inventory.git_head == preview.current_git_head,
            "Git HEAD changed after checkpoint review"
        );
        access.scope.validate()?;
        let pending = preview.pending.clone();
        let checkpoint = preview.checkpoint.id;
        let changes = plan.batch.change_count();
        if changes == 0 && pending.is_none() {
            return Ok(CheckpointReceipt {
                checkpoint,
                changes,
                operation: None,
                preserved: None,
                recovery_files: Vec::new(),
            });
        }
        let inverse = pending
            .is_none()
            .then(|| plan.inverse(access.identity.clone()));
        let state = access
            .store
            .begin_checkpoint_restore(
                lease.clone(),
                BeginCheckpointRestore {
                    workspace: access.key.clone(),
                    target: checkpoint,
                    prune: preview.prune,
                    pending: pending.clone(),
                    batch: plan.batch.id,
                    inverse,
                    storage_limit: access.limits.max_store_bytes,
                },
            )
            .await?;
        let operation = state.id;
        let preserved = state.inverse;
        let worker_lease = lease.clone();
        let result = tokio::task::spawn_blocking(move || {
            let _lease = worker_lease;
            execute(
                access.workspace,
                access.scope,
                plan,
                access.limits.max_file_bytes as usize,
                &cancel,
            )
        })
        .await
        .context("checkpoint restore worker stopped. The restore remains pending")?;
        let recovery_files = result.1;
        match result.0 {
            ActionResult::Completed { .. } => {
                access
                    .store
                    .settle_checkpoint_restore(
                        lease,
                        access.key,
                        state,
                        RestoreSettlement::Completed,
                    )
                    .await
                    .context("could not settle checkpoint restore. Preview it again")?;
                Ok(CheckpointReceipt {
                    checkpoint,
                    changes,
                    operation: Some(operation),
                    preserved: Some(preserved),
                    recovery_files,
                })
            }
            ActionResult::Rejected(error) => {
                access
                    .store
                    .settle_checkpoint_restore(
                        lease,
                        access.key,
                        state,
                        RestoreSettlement::Rejected(pending),
                    )
                    .await?;
                bail!("{error}")
            }
            ActionResult::Uncertain(error) => bail!(
                "checkpoint restore {operation} interrupted: {error}. Resume with alsvth checkpoints restore {checkpoint}"
            ),
        }
    }
}

fn execute(
    workspace: Workspace,
    scope: ConfigScope,
    plan: Plan,
    limit: usize,
    cancel: &CancellationToken,
) -> (ActionResult, Vec<PathBuf>) {
    let result = validate(&workspace, &scope, &plan, limit, cancel);
    let recovery_files = plan.preview.recovery_files;
    if let Err(error) = result {
        return (ActionResult::Rejected(format!("{error:#}")), recovery_files);
    }
    let mut created = false;
    let mut result = match create_directories(
        &workspace,
        &plan.preview.create_directories,
        &mut created,
        cancel,
    ) {
        Ok(()) => plan
            .batch
            .execute(&workspace, "Workspace checkpoint".into(), cancel),
        Err(error) => ActionResult::Rejected(format!("{error:#}")),
    };
    if created && let ActionResult::Rejected(error) = result {
        result = ActionResult::Uncertain(format!(
            "created parent directories before publication stopped: {error}"
        ));
    }
    (result, recovery_files)
}

fn create_directories(
    workspace: &Workspace,
    directories: &[PathBuf],
    created: &mut bool,
    cancel: &CancellationToken,
) -> Result<()> {
    #[cfg(unix)]
    {
        use rustix::fs::{Mode, mkdirat};

        for path in directories {
            ensure!(!cancel.is_cancelled(), "checkpoint restore cancelled");
            let (parent, name) = workspace.parent(path)?;
            mkdirat(&parent, &name, Mode::RWXU)
                .with_context(|| format!("create directory {}", path.display()))?;
            *created = true;
            parent
                .sync_all()
                .with_context(|| format!("persist directory {}", path.display()))?;
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (workspace, directories, created, cancel);
        bail!("checkpoint directory creation is unavailable on this platform")
    }
}
fn validate(
    workspace: &Workspace,
    scope: &ConfigScope,
    plan: &Plan,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<()> {
    scope.validate()?;
    workspace.validate_scope()?;
    ensure!(!cancel.is_cancelled(), "checkpoint restore cancelled");
    ensure!(
        missing_directories(workspace, &plan.batch)? == plan.preview.create_directories,
        "checkpoint parent directories changed after review"
    );
    for change in &plan.batch.changes {
        let current = workspace.read_if_present_with_limit(&change.path, limit)?;
        ensure!(
            current
                .as_ref()
                .map(|file| (&file.fingerprint, file.permissions()))
                == change
                    .baseline
                    .as_ref()
                    .map(|file| (&file.fingerprint, file.permissions())),
            "{} changed after checkpoint review",
            change.path.display()
        );
    }
    Ok(())
}

pub(super) fn missing_directories(
    workspace: &Workspace,
    batch: &EditBatch,
) -> Result<Vec<PathBuf>> {
    #[cfg(unix)]
    {
        let mut directories = BTreeSet::new();
        for change in batch
            .changes
            .iter()
            .filter(|change| change.replacement.is_some() && change.baseline.is_none())
        {
            for parent in change
                .path
                .ancestors()
                .skip(1)
                .take_while(|path| !path.as_os_str().is_empty())
            {
                workspace.validate_path(parent)?;
                match workspace.directory(parent) {
                    Ok(_) => break,
                    Err(error) if crate::workspace::missing_path(&error) => {
                        ensure!(
                            workspace.path_edit(parent) != alsvith_core::Rule::Deny,
                            "directory creation is denied for {}",
                            parent.display()
                        );
                        directories.insert(parent.to_owned());
                    }
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("inspect directory {}", parent.display()));
                    }
                }
            }
        }
        Ok(directories.into_iter().collect())
    }
    #[cfg(not(unix))]
    {
        let _ = (workspace, batch);
        bail!("checkpoint directory creation is unavailable on this platform")
    }
}
