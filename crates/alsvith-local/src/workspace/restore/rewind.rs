use std::{
    collections::{BTreeMap, btree_map::Entry},
    path::PathBuf,
};

use anyhow::{Result, ensure};

use crate::store::edits::{EditSnapshot, FileStamp, PendingRewind, SavedFile};

use super::{EditBatch, Workspace, inspect_path, validate_path};

pub(super) fn inspect(
    workspace: &Workspace,
    identity: &str,
    edits: Vec<EditSnapshot>,
    pending: Option<&PendingRewind>,
) -> Result<(EditBatch, Vec<PathBuf>)> {
    let mut files = BTreeMap::<PathBuf, SavedFile>::new();
    for edit in edits {
        ensure!(
            edit.entry.workspace == workspace.root() && edit.root_identity == identity,
            "workspace edit {} belongs to a different directory. Choose a later turn",
            edit.entry.id
        );
        for file in edit.files {
            match files.entry(file.path.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(file);
                }
                Entry::Occupied(mut entry) => {
                    let chain = entry.get_mut();
                    let between_edits = file.original.as_ref().map(|original| {
                        FileStamp::for_bytes(original.text.as_bytes(), original.mode)
                    });
                    ensure!(
                        chain.replacement == between_edits,
                        "{} changed between saved edits. Choose a later turn or restore the file manually",
                        file.path.display()
                    );
                    chain.replacement = file.replacement;
                }
            }
        }
    }
    inspect_files(
        workspace,
        files.into_values().collect(),
        pending,
        "the saved edit",
    )
}

pub(super) fn inspect_files(
    workspace: &Workspace,
    mut files: Vec<SavedFile>,
    pending: Option<&PendingRewind>,
    baseline_label: &str,
) -> Result<(EditBatch, Vec<PathBuf>)> {
    for file in &files {
        validate_path(workspace, &file.path)?;
    }
    // Stable positions let a resumed attempt find backups even when some paths already match.
    files.sort_by(|left, right| {
        left.original
            .is_none()
            .cmp(&right.original.is_none())
            .then_with(|| left.path.cmp(&right.path))
    });
    let mut changes = Vec::with_capacity(files.len());
    for file in files {
        changes.push(inspect_path(
            workspace,
            file.path,
            file.original.map(Into::into),
            file.replacement.as_ref(),
            baseline_label,
        )?);
    }
    let batch = EditBatch::new(changes);
    let recovery = batch.retained_backups(
        workspace,
        pending.map_or(&[], |state| state.batches.as_slice()),
    )?;
    Ok((batch, recovery))
}
