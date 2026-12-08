use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs::{File, TryLockError},
    io::Write,
};

use alsvith_core::Rule;
use anyhow::{Context, Result, bail, ensure};
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, unlinkat};
use tokio_util::sync::CancellationToken;

use crate::workspace::{Version, Workspace, read_at_with_limit, same_directory};

use super::{EditBatch, FileChange, backup_name};

pub(super) fn apply(
    workspace: &Workspace,
    batch: &EditBatch,
    cancel: &CancellationToken,
    published: &mut Vec<String>,
) -> Result<()> {
    let mut directories = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut targets = Vec::with_capacity(batch.changes.len());
    let mut absent = Vec::new();
    for (index, change) in batch.changes.iter().enumerate() {
        ensure!(
            workspace.path_edit(&change.path) != Rule::Deny,
            "workspace path is denied for editing"
        );
        let (directory, name) = match workspace.parent(&change.path) {
            Ok(parent) => parent,
            Err(error)
                if change.baseline.is_none()
                    && change.replacement.is_none()
                    && crate::workspace::missing_path(&error) =>
            {
                absent.push(change);
                continue;
            }
            // A new file may name folders that do not exist yet.
            Err(error) if change.baseline.is_none() && crate::workspace::missing_path(&error) => {
                workspace.create_parents(&change.path)?;
                workspace.parent(&change.path)?
            }
            Err(error) => return Err(error),
        };
        let stat = rustix::fs::fstat(&directory)?;
        let identity = (stat.st_dev, stat.st_ino);
        ensure!(
            seen.insert((identity, name.clone())),
            "two patch paths identify the same target"
        );
        directories.entry(identity).or_insert(directory);
        targets.push((index, identity, name, change));
    }
    let _locks = directories
        .values()
        .map(DirectoryLock::acquire)
        .collect::<Result<Vec<_>>>()?;
    let mut staged = Vec::with_capacity(targets.len());
    for (index, identity, name, change) in targets {
        ensure!(!cancel.is_cancelled(), "edit cancelled during staging");
        staged.push(
            Staged::prepare(
                &directories[&identity],
                name,
                change,
                backup_name(batch.id, index),
                batch.file_limit,
            )
            .with_context(|| format!("stage {}", change.path.display()))?,
        );
    }
    for file in &staged {
        file.validate(workspace)?;
    }
    verify_absent(workspace, &absent, batch.file_limit)?;
    for directory in directories.values() {
        directory.sync_all().context("persist staged changes")?;
    }
    for file in &mut staged {
        if !file.updates {
            continue;
        }
        ensure!(!cancel.is_cancelled(), "edit cancelled before publication");
        file.validate(workspace)?;
        file.publish()?;
        published.push(file.change.path.display().to_string());
        file.directory
            .sync_all()
            .context("persist the published edit")?;
        file.verify(workspace)?;
    }
    // Keep displaced files until every path has published and been verified.
    if staged.len() > 1 || published.is_empty() {
        for file in &staged {
            file.verify(workspace)?;
        }
    }
    verify_absent(workspace, &absent, batch.file_limit)?;
    for file in &staged {
        if file.updates && file.change.baseline.is_some() {
            file.verify_displaced()?;
            unlinkat(file.directory, &file.backup, AtFlags::empty()).with_context(|| {
                format!("remove completed backup for {}", file.change.path.display())
            })?;
        }
    }
    for directory in directories.values() {
        directory.sync_all().context("persist backup cleanup")?;
    }
    Ok(())
}

fn verify_absent(workspace: &Workspace, absent: &[&FileChange], limit: usize) -> Result<()> {
    for file in absent {
        ensure!(
            workspace
                .read_if_present_with_limit(&file.path, limit)?
                .is_none(),
            "{} appeared after review. Review a new diff before applying",
            file.path.display()
        );
    }
    Ok(())
}

fn same_version(first: Option<&Version>, second: Option<&Version>) -> bool {
    first.map(|v| (&v.fingerprint, v.mode)) == second.map(|v| (&v.fingerprint, v.mode))
}

struct DirectoryLock<'a>(&'a File);

impl<'a> DirectoryLock<'a> {
    fn acquire(directory: &'a File) -> Result<Self> {
        match directory.try_lock() {
            Ok(()) => Ok(Self(directory)),
            Err(TryLockError::WouldBlock) => {
                bail!("another edit is active in the target directory")
            }
            Err(TryLockError::Error(error)) => Err(error).context("lock target directory"),
        }
    }
}

impl Drop for DirectoryLock<'_> {
    fn drop(&mut self) {
        // A concurrently spawned process can briefly inherit the same open file description.
        let _ = self.0.unlock();
    }
}

struct Staged<'a> {
    directory: &'a File,
    name: OsString,
    backup: OsString,
    change: &'a FileChange,
    updates: bool,
    discard_stage: bool,
    file_limit: usize,
}

impl<'a> Staged<'a> {
    fn prepare(
        directory: &'a File,
        name: OsString,
        change: &'a FileChange,
        backup: OsString,
        file_limit: usize,
    ) -> Result<Self> {
        let mut staged = Self {
            directory,
            name,
            backup,
            change,
            updates: change.is_change(),
            discard_stage: false,
            file_limit,
        };
        if staged.updates
            && let Some(replacement) = &change.replacement
        {
            let fd = openat(
                directory,
                &staged.backup,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::RUSR | Mode::WUSR,
            )?;
            staged.discard_stage = true;
            let mut file = File::from(fd);
            file.write_all(&replacement.bytes)?;
            rustix::fs::fchmod(&file, Mode::from_bits_truncate(replacement.mode))?;
            file.sync_all()?;
        }
        Ok(staged)
    }

    fn validate_parent(&self, workspace: &Workspace) -> Result<()> {
        let path = &self.change.path;
        let (current_parent, _) = workspace.parent(path)?;
        ensure!(
            same_directory(self.directory, &current_parent)?,
            "{}: target directory changed while applying the edit",
            path.display()
        );
        Ok(())
    }

    fn validate(&self, workspace: &Workspace) -> Result<()> {
        self.validate_baseline(workspace)?;
        if !self.updates {
            return Ok(());
        }
        let staged = read_at_with_limit(self.directory, &self.backup, self.file_limit)?;
        ensure!(
            match (&self.change.replacement, &staged) {
                (None, None) => true,
                (Some(replacement), Some(file)) => replacement.matches(file),
                _ => false,
            },
            "{}: the staging path changed",
            self.change.path.display()
        );
        Ok(())
    }

    fn validate_baseline(&self, workspace: &Workspace) -> Result<()> {
        self.validate_parent(workspace)?;
        let path = &self.change.path;
        let current = read_at_with_limit(self.directory, &self.name, self.file_limit)?;
        ensure!(
            same_version(self.change.baseline.as_ref(), current.as_ref()),
            "{}: file changed after review. Review a new diff before applying",
            path.display()
        );
        Ok(())
    }

    fn publish(&mut self) -> Result<()> {
        let (from, to, flags) = if self.change.replacement.is_none() {
            (&self.name, &self.backup, RenameFlags::NOREPLACE)
        } else if self.change.baseline.is_some() {
            (&self.backup, &self.name, RenameFlags::EXCHANGE)
        } else {
            (&self.backup, &self.name, RenameFlags::NOREPLACE)
        };
        renameat_with(self.directory, from, self.directory, to, flags).with_context(|| {
            format!("publish reviewed change to {}", self.change.path.display())
        })?;
        self.discard_stage = false;
        Ok(())
    }

    fn verify(&self, workspace: &Workspace) -> Result<()> {
        if !self.updates {
            return self.validate_baseline(workspace);
        }
        self.validate_parent(workspace)?;
        if self.change.baseline.is_some() {
            self.verify_displaced()?;
        }
        let current = read_at_with_limit(self.directory, &self.name, self.file_limit)?;
        let matches = match (&self.change.replacement, &current) {
            (None, None) => true,
            (Some(replacement), Some(current)) => replacement.matches(current),
            _ => false,
        };
        ensure!(
            matches,
            "{}: published file differs from the reviewed change",
            self.change.path.display()
        );
        Ok(())
    }

    fn verify_displaced(&self) -> Result<()> {
        let displaced = read_at_with_limit(self.directory, &self.backup, self.file_limit)?;
        ensure!(
            same_version(self.change.baseline.as_ref(), displaced.as_ref()),
            "concurrent edit detected. Displaced version retained as {} beside {}",
            self.backup.to_string_lossy(),
            self.change.path.display()
        );
        Ok(())
    }
}

impl Drop for Staged<'_> {
    fn drop(&mut self) {
        if self.discard_stage {
            let _ = unlinkat(self.directory, &self.backup, AtFlags::empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_lock_releases_with_a_duplicate_descriptor_open() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let directory = File::open(workspace.path())?;
        let inherited = directory.try_clone()?;
        let lock = DirectoryLock::acquire(&directory)?;
        let next_editor = File::open(workspace.path())?;
        assert!(matches!(
            next_editor.try_lock(),
            Err(TryLockError::WouldBlock)
        ));
        drop(lock);
        drop(directory);
        assert!(next_editor.try_lock().is_ok());
        drop(inherited);
        Ok(())
    }
}
