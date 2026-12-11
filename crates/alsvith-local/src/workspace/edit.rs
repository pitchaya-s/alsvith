mod preview;
#[cfg(target_os = "linux")]
mod publish;

use std::path::PathBuf;

use alsvith_core::ActionResult;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{Version, Workspace};

pub(crate) struct FileChange {
    pub path: PathBuf,
    pub baseline: Option<Version>,
    pub replacement: Option<Replacement>,
}

pub(crate) struct Replacement {
    pub bytes: Vec<u8>,
    pub mode: u32,
}

impl FileChange {
    pub(crate) fn replace(path: PathBuf, baseline: Option<Version>, text: String) -> Self {
        let mode = baseline
            .as_ref()
            .map_or(0o600, |file| file.permissions() & 0o777);
        Self {
            path,
            baseline,
            replacement: Some(Replacement::text(text, mode)),
        }
    }

    pub(crate) fn is_change(&self) -> bool {
        match (&self.baseline, &self.replacement) {
            (None, None) => false,
            (Some(before), Some(after)) => !after.matches(before),
            _ => true,
        }
    }
}

impl Replacement {
    pub(crate) fn text(text: String, mode: u32) -> Self {
        Self {
            bytes: text.into_bytes(),
            mode,
        }
    }

    pub(crate) fn matches(&self, version: &Version) -> bool {
        self.bytes == version.bytes && self.mode == version.permissions()
    }
}

pub(crate) struct EditBatch {
    pub id: Uuid,
    pub changes: Vec<FileChange>,
    file_limit: usize,
}

impl EditBatch {
    pub(crate) fn new(changes: Vec<FileChange>) -> Self {
        Self::with_file_limit(changes, super::MAX_FILE_BYTES)
    }

    pub(super) fn with_file_limit(changes: Vec<FileChange>, file_limit: usize) -> Self {
        Self {
            id: Uuid::new_v4(),
            changes,
            file_limit,
        }
    }

    pub(crate) fn recovery_hint(&self) -> String {
        format!(
            "Check for .alsvith-recovery-{}-* beside the paths in the preview. The suffix is the file's position in the preview.",
            self.id
        )
    }

    pub(crate) fn change_count(&self) -> usize {
        self.changes
            .iter()
            .filter(|change| change.is_change())
            .count()
    }

    pub(super) fn retained_backups(
        &self,
        workspace: &Workspace,
        attempts: &[Uuid],
    ) -> anyhow::Result<Vec<PathBuf>> {
        #[cfg(unix)]
        {
            use anyhow::Context;
            use rustix::{
                fs::{AtFlags, statat},
                io::Errno,
            };

            let mut backups = Vec::new();
            if attempts.is_empty() {
                return Ok(backups);
            }
            for (index, change) in self.changes.iter().enumerate() {
                let (directory, _) = match workspace.parent(&change.path) {
                    Ok(parent) => parent,
                    Err(error) if super::missing_path(&error) => continue,
                    Err(error) => return Err(error),
                };
                for &attempt in attempts {
                    let name = backup_name(attempt, index);
                    let path = change.path.with_file_name(&name);
                    match statat(&directory, &name, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(_) => backups.push(path),
                        Err(Errno::NOENT) => {}
                        Err(error) => {
                            return Err(error).with_context(|| {
                                format!("inspect recovery file {}", path.display())
                            });
                        }
                    }
                }
            }
            Ok(backups)
        }
        #[cfg(not(unix))]
        {
            let _ = (workspace, attempts);
            Ok(Vec::new())
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn execute(
        self,
        workspace: &Workspace,
        source: String,
        cancel: &CancellationToken,
    ) -> ActionResult {
        let mut published = Vec::new();
        match publish::apply(workspace, &self, cancel, &mut published) {
            Ok(()) => {
                let content = self
                    .changes
                    .iter()
                    .filter(|change| change.is_change())
                    .map(|change| {
                        let verb = if change.replacement.is_some() {
                            "Saved"
                        } else {
                            "Removed"
                        };
                        format!("{verb} {}", change.path.display())
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                ActionResult::Completed {
                    content,
                    source,
                    images: Vec::new(),
                }
            }
            Err(error) if published.is_empty() => ActionResult::Rejected(format!("{error:#}")),
            Err(error) => ActionResult::Uncertain(format!(
                "{error:#}\nPublished paths\n{}\n{}",
                published.join("\n"),
                self.recovery_hint(),
            )),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn execute(
        self,
        _workspace: &Workspace,
        _source: String,
        _cancel: &CancellationToken,
    ) -> ActionResult {
        ActionResult::Rejected("safe edits are unavailable on this platform".into())
    }
}

#[cfg(unix)]
pub(super) fn backup_name(batch: Uuid, index: usize) -> std::ffi::OsString {
    format!(".alsvith-recovery-{batch}-{}", index + 1).into()
}
