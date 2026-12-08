use std::{
    collections::BTreeMap,
    fmt::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    config::CheckpointLimits,
    store::checkpoints::{
        Checkpoint, CheckpointFile, CheckpointInfo, CheckpointRestoreState, NewCheckpoint,
    },
    workspace::{EditBatch, FileChange, Replacement, Version, Workspace, normal_path},
};

use super::{
    inventory::{Inventory, regular_file},
    publication::missing_directories,
};

#[derive(Clone, Debug, Serialize)]
pub struct CheckpointPreview {
    pub checkpoint: CheckpointInfo,
    pub prune: bool,
    pub current_git_head: Option<String>,
    pub pending: Option<CheckpointRestoreState>,
    pub changes: Vec<CheckpointChange>,
    pub create_directories: Vec<PathBuf>,
    pub recovery_files: Vec<PathBuf>,
    pub diff: String,
    pub confirmation: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct CheckpointChange {
    pub path: PathBuf,
    pub before: Option<FileVersion>,
    pub after: Option<FileVersion>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FileVersion {
    pub bytes: usize,
    pub mode: u32,
    pub sha256: String,
}

pub(super) struct Plan {
    pub batch: EditBatch,
    pub preview: CheckpointPreview,
}

pub(super) struct Inputs {
    pub target: Checkpoint,
    pub inverse: Option<Checkpoint>,
    pub pending: Option<CheckpointRestoreState>,
    pub prune: bool,
    pub inventory: Inventory,
    pub limits: CheckpointLimits,
}

pub(super) fn inspect(
    workspace: &Workspace,
    inputs: Inputs,
    cancel: &CancellationToken,
) -> Result<Plan> {
    let Inputs {
        target,
        inverse,
        pending,
        prune,
        inventory,
        limits,
    } = inputs;
    let info = target.info;
    let file_limit = limits.max_file_bytes as usize;
    ensure!(
        !prune || info.full_workspace,
        "pruning requires a workspace checkpoint. Pre-restore checkpoints cover affected paths"
    );
    let mut saved: BTreeMap<_, _> = target
        .files
        .into_iter()
        .map(|file| (file.path, file.contents))
        .collect();
    let mut changes = Vec::new();
    let mut size = RestoreSize::default();
    if let Some(inverse) = inverse {
        ensure!(
            inverse.info.git_head == inventory.git_head,
            "Git HEAD changed during the pending checkpoint restore"
        );
        for file in inverse.files {
            let desired = saved.remove(&file.path).flatten();
            let change = observe(workspace, file.path, desired, file_limit, cancel)?;
            ensure!(
                !change.is_change()
                    || matches_contents(change.baseline.as_ref(), file.contents.as_ref()),
                "{} changed during the pending restore",
                change.path.display()
            );
            size.include(&change, changes.len(), limits)?;
            changes.push(change);
        }
    } else {
        if prune {
            for path in inventory.paths {
                if !saved.contains_key(&path) && regular_file(workspace, &path)? {
                    saved.insert(path, None);
                }
            }
        }
        for (path, desired) in saved {
            let change = observe(workspace, path, desired, file_limit, cancel)?;
            if change.is_change() {
                size.include(&change, changes.len(), limits)?;
                changes.push(change);
            }
        }
    }
    // An interrupted attempt keeps these positions so its backup names remain recoverable.
    changes.sort_by(|left, right| {
        left.replacement
            .is_none()
            .cmp(&right.replacement.is_none())
            .then_with(|| left.path.cmp(&right.path))
    });
    let batch = EditBatch::with_file_limit(changes, file_limit);
    let create_directories = missing_directories(workspace, &batch)?;
    let recovery_files = batch.retained_backups(
        workspace,
        pending
            .as_ref()
            .map_or(&[], |state| state.batches.as_slice()),
    )?;
    let changes: Vec<_> = batch
        .changes
        .iter()
        .filter(|change| change.is_change())
        .map(describe)
        .collect();
    let diff = preview_text(&batch, &changes, &create_directories)?;
    let mut hash = Sha256::new();
    let versions: Vec<_> = batch
        .changes
        .iter()
        .map(|change| {
            let before = change
                .baseline
                .as_ref()
                .map(|file| (&file.fingerprint, file.permissions()));
            let after = change
                .replacement
                .as_ref()
                .map(|file| (Sha256::digest(&file.bytes).to_vec(), file.mode));
            (&change.path, before, after)
        })
        .collect();
    serde_json::to_writer(
        &mut hash,
        &(
            info.id,
            workspace.root(),
            target.root_identity,
            prune,
            &inventory.git_head,
            &pending,
            &create_directories,
            versions,
        ),
    )?;
    let preview = CheckpointPreview {
        checkpoint: info,
        prune,
        current_git_head: inventory.git_head,
        pending,
        changes,
        create_directories,
        recovery_files,
        diff,
        confirmation: format!("{:x}", hash.finalize()),
    };
    Ok(Plan { batch, preview })
}

impl Plan {
    pub(super) fn inverse(&self, identity: String) -> NewCheckpoint {
        let checkpoint = &self.preview.checkpoint;
        let digest = checkpoint.id.simple().to_string();
        NewCheckpoint {
            name: format!("Before restoring {} ({})", checkpoint.name, &digest[..8]),
            workspace: checkpoint.workspace.to_string_lossy().into_owned(),
            root_identity: identity,
            git_head: self.preview.current_git_head.clone(),
            full_workspace: false,
            files: self
                .batch
                .changes
                .iter()
                .map(|change| CheckpointFile {
                    path: change.path.clone(),
                    contents: change.baseline.as_ref().map(|current| Replacement {
                        bytes: current.bytes.clone(),
                        mode: current.permissions(),
                    }),
                })
                .collect(),
        }
    }
}

fn observe(
    workspace: &Workspace,
    path: PathBuf,
    replacement: Option<Replacement>,
    limit: usize,
    cancel: &CancellationToken,
) -> Result<FileChange> {
    ensure!(!cancel.is_cancelled(), "checkpoint cancelled");
    ensure!(
        normal_path(&path).as_ref() == Some(&path),
        "invalid saved checkpoint path"
    );
    workspace.validate_path(&path)?;
    ensure!(
        workspace.path_read(&path) == Rule::Allow,
        "checkpoint access to {} is denied",
        path.display()
    );
    if let Some(file) = &replacement {
        ensure!(
            file.bytes.len() <= limit && file.mode <= 0o777,
            "{} exceeds current file or mode limits",
            path.display()
        );
    }
    let baseline = workspace
        .read_if_present_with_limit(&path, limit)
        .with_context(|| format!("inspect {}", path.display()))?;
    let change = FileChange {
        path,
        baseline,
        replacement,
    };
    if change.is_change() {
        ensure!(
            workspace.path_edit(&change.path) != Rule::Deny,
            "restore access to {} is denied",
            change.path.display()
        );
        ensure!(
            change
                .baseline
                .as_ref()
                .is_none_or(|file| file.permissions() <= 0o777),
            "{} has special permission bits. Preserve it before restoring",
            change.path.display()
        );
    }
    Ok(change)
}

#[derive(Default)]
struct RestoreSize {
    current: usize,
    saved: usize,
}

impl RestoreSize {
    fn include(
        &mut self,
        change: &FileChange,
        paths: usize,
        limits: CheckpointLimits,
    ) -> Result<()> {
        self.current += change.baseline.as_ref().map_or(0, |file| file.bytes.len());
        self.saved += change
            .replacement
            .as_ref()
            .map_or(0, |file| file.bytes.len());
        ensure!(
            paths < limits.max_paths as usize
                && self.current <= limits.max_bytes as usize
                && self.saved <= limits.max_bytes as usize,
            "checkpoint restore exceeds its path or byte limits"
        );
        Ok(())
    }
}

fn matches_contents(current: Option<&Version>, saved: Option<&Replacement>) -> bool {
    match (current, saved) {
        (None, None) => true,
        (Some(current), Some(saved)) => saved.matches(current),
        _ => false,
    }
}

fn describe(change: &FileChange) -> CheckpointChange {
    CheckpointChange {
        path: change.path.clone(),
        before: change.baseline.as_ref().map(|file| FileVersion {
            bytes: file.bytes.len(),
            mode: file.permissions(),
            sha256: file.sha256.clone(),
        }),
        after: change.replacement.as_ref().map(|file| FileVersion {
            bytes: file.bytes.len(),
            mode: file.mode,
            sha256: format!("{:x}", Sha256::digest(&file.bytes)),
        }),
    }
}

fn preview_text(
    batch: &EditBatch,
    changes: &[CheckpointChange],
    directories: &[PathBuf],
) -> Result<String> {
    if changes.is_empty() {
        return Ok("All reviewed paths already match the checkpoint.".into());
    }
    let mut text = String::new();
    for directory in directories {
        writeln!(text, "Create directory {}", directory.display())?;
    }
    for file in changes {
        let (action, mode, size) = match (&file.before, &file.after) {
            (None, Some(after)) => ("Create", after.mode, after.bytes),
            (Some(before), None) => ("Remove", before.mode, before.bytes),
            (_, Some(after)) => ("Replace", after.mode, after.bytes),
            (None, None) => continue,
        };
        writeln!(
            text,
            "{action} {} · {size} bytes · {mode:04o}",
            file.path.display()
        )?;
    }
    let mut shown = 0;
    let mut diffs = String::new();
    let deadline = Instant::now() + Duration::from_millis(200);
    for change in batch.changes.iter().filter(|change| change.is_change()) {
        if Instant::now() >= deadline || diffs.len() >= 64 * 1024 {
            break;
        }
        let before = diffs.len();
        if change.append_text_diff(&mut diffs, deadline).is_ok() && diffs.len() <= 64 * 1024 {
            shown += 1;
        } else {
            diffs.truncate(before);
        }
    }
    if shown < changes.len() {
        writeln!(
            text,
            "\n{} paths shown as file operations.",
            changes.len() - shown
        )?;
    }
    if !diffs.is_empty() {
        writeln!(text)?;
        text.push_str(&diffs);
    }
    Ok(text)
}
