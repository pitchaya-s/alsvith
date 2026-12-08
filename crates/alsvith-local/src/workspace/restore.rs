mod planner;
mod rewind;

pub use planner::prepare_restore;

use std::path::{Path, PathBuf};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    config::ConfigScope,
    store::{
        ConversationPreview, ConversationReceipt, SessionOwner,
        edits::{EditSnapshot, FileStamp, PendingRewind, Rewind},
    },
};

use super::{EditBatch, FileChange, Replacement, Version, Workspace};

#[derive(Clone, Copy, Serialize)]
#[serde(untagged)]
pub enum RestoreTarget {
    Edit {
        edit: Uuid,
    },
    Before {
        before: i64,
        #[serde(
            rename = "include_conversation",
            skip_serializing_if = "std::ops::Not::not"
        )]
        conversation: bool,
    },
    Redo {
        redo: Option<Uuid>,
    },
}

#[derive(Serialize)]
pub struct RestorePreview {
    pub session: Uuid,
    #[serde(flatten)]
    pub target: RestoreTarget,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<Uuid>,
    pub workspace: PathBuf,
    pub changes: usize,
    pub unchanged: Vec<PathBuf>,
    pub recovery_files: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<ConversationPreview>,
    pub diff: String,
    pub confirmation: String,
}

#[derive(Serialize)]
pub struct RestoreReceipt {
    pub id: Uuid,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restored: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub redone: bool,
    pub changes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<Uuid>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub recovery_files: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conversation: Option<ConversationReceipt>,
}

pub struct EditRestore<'a> {
    owner: SessionOwner<'a>,
    workspace: Workspace,
    scope: ConfigScope,
    batch: EditBatch,
    operation: RestoreOperation,
    preview: RestorePreview,
}

enum RestoreOperation {
    Edit(Uuid),
    Revision(Box<Rewind>),
}

impl EditRestore<'_> {
    pub fn preview(&self) -> &RestorePreview {
        &self.preview
    }

    pub fn into_preview(self) -> RestorePreview {
        self.preview
    }

    pub async fn apply(
        self,
        confirmation: &str,
        cancel: CancellationToken,
    ) -> Result<RestoreReceipt> {
        ensure!(
            confirmation == self.preview.confirmation,
            "the restore preview changed or the confirmation is incorrect. Review the current diff"
        );
        match self.operation {
            RestoreOperation::Edit(edit) => {
                let changes = self
                    .owner
                    .publish_restore(edit, self.workspace, self.batch, self.scope, cancel)
                    .await?;
                Ok(RestoreReceipt {
                    id: edit,
                    restored: true,
                    redone: false,
                    changes,
                    before: None,
                    edits: Vec::new(),
                    recovery_files: Vec::new(),
                    conversation: None,
                })
            }
            RestoreOperation::Revision(rewind) => {
                let before = rewind.before;
                let redone = rewind.redo.is_some();
                let (id, changes, conversation) = self
                    .owner
                    .publish_revision(*rewind, self.workspace, self.batch, self.scope, cancel)
                    .await?;
                Ok(RestoreReceipt {
                    id,
                    restored: !redone,
                    redone,
                    changes,
                    before: Some(before),
                    edits: self.preview.edits,
                    recovery_files: self.preview.recovery_files,
                    conversation,
                })
            }
        }
    }
}

fn inspect(workspace: &Workspace, snapshot: EditSnapshot) -> Result<(EditBatch, Vec<PathBuf>)> {
    for file in &snapshot.files {
        validate_path(workspace, &file.path)?;
    }
    let mut changes = Vec::with_capacity(snapshot.files.len());
    let mut recovery_files = Vec::new();
    for (position, file) in snapshot.files.into_iter().enumerate() {
        let change = inspect_path(
            workspace,
            file.path,
            file.original.map(Into::into),
            file.replacement.as_ref(),
            "the saved edit",
        )?;
        if let Some(recovery) = inspect_recovery_file(workspace, &change, snapshot.batch, position)?
        {
            recovery_files.push(recovery);
        }
        changes.push(change);
    }
    // Publish regular files before removals, then keep the already-original targets as guards.
    changes.sort_by_key(|file| (!file.is_change(), file.replacement.is_none()));
    Ok((EditBatch::new(changes), recovery_files))
}

fn validate_path(workspace: &Workspace, path: &Path) -> Result<()> {
    workspace.validate_path(path)?;
    ensure!(
        workspace.path_edit(path) != Rule::Deny,
        "restore access to {} is denied",
        path.display()
    );
    Ok(())
}

fn inspect_path(
    workspace: &Workspace,
    path: PathBuf,
    replacement: Option<Replacement>,
    expected: Option<&FileStamp>,
    baseline_label: &str,
) -> Result<FileChange> {
    let baseline = workspace
        .read_version(&path)
        .with_context(|| format!("inspect {}", path.display()))?;
    let change = FileChange {
        path,
        baseline,
        replacement,
    };
    if change.is_change() {
        ensure!(
            matches_stamp(change.baseline.as_ref(), expected),
            "{} changed since {baseline_label}. Restore stopped before writing",
            change.path.display()
        );
        ensure!(
            change
                .replacement
                .as_ref()
                .is_none_or(|file| file.mode <= 0o777),
            "{} has saved special permission bits. Restore its contents manually",
            change.path.display()
        );
    }
    Ok(change)
}

fn matches_stamp(version: Option<&Version>, stamp: Option<&FileStamp>) -> bool {
    match (version, stamp) {
        (None, None) => true,
        (Some(version), Some(stamp)) => {
            version.sha256 == stamp.digest && version.permissions() == stamp.mode
        }
        _ => false,
    }
}

#[cfg(unix)]
fn inspect_recovery_file(
    workspace: &Workspace,
    file: &FileChange,
    batch: Uuid,
    position: usize,
) -> Result<Option<PathBuf>> {
    let (dir, _) = workspace.parent(&file.path)?;
    let name = super::edit::backup_name(batch, position);
    let path = file.path.with_file_name(&name);
    let Some(saved) = super::read_at(&dir, &name)
        .with_context(|| format!("inspect recovery file {}", path.display()))?
    else {
        return Ok(None);
    };
    ensure!(
        !file.is_change()
            || file
                .replacement
                .as_ref()
                .is_some_and(|original| original.matches(&saved)),
        "{} contains a different displaced version. Inspect it before restoring {}",
        path.display(),
        file.path.display()
    );
    Ok(Some(path))
}

#[cfg(not(unix))]
fn inspect_recovery_file(
    _: &Workspace,
    _: &FileChange,
    _: Uuid,
    _: usize,
) -> Result<Option<PathBuf>> {
    Ok(None)
}

fn confirmation(
    preview: &RestorePreview,
    pending: Option<&PendingRewind>,
    identity: &str,
    batch: &EditBatch,
) -> Result<String> {
    let files = batch
        .changes
        .iter()
        .map(|file| {
            let current = file
                .baseline
                .as_ref()
                .map(|before| (&before.fingerprint, before.permissions()));
            let desired = file
                .replacement
                .as_ref()
                .map(|after| (Sha256::digest(&after.bytes).to_vec(), after.mode));
            (&file.path, current, desired)
        })
        .collect::<Vec<_>>();
    let mut digest = Sha256::new();
    serde_json::to_writer(
        &mut digest,
        &(
            preview.session,
            preview.target,
            &preview.workspace,
            identity,
            &preview.edits,
            pending.map(|rewind| (rewind.id, &rewind.batches)),
            &preview.recovery_files,
            preview
                .conversation
                .as_ref()
                .map(|preview| &preview.confirmation),
            files,
        ),
    )?;
    Ok(format!("{:x}", digest.finalize()))
}
