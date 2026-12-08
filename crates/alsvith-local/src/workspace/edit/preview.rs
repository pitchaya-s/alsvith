use std::{
    fmt::Write,
    time::{Duration, Instant},
};

use anyhow::{Result, ensure};
use similar::TextDiff;

use crate::workspace::{MAX_FILE_BYTES, Version};

use super::{EditBatch, FileChange};

const MAX_DIFF: usize = 96 * 1024;

impl EditBatch {
    pub(crate) fn preview(&self) -> Result<(String, String)> {
        let mut changes = self.changes.iter().filter(|change| change.is_change());
        let target = match changes.next() {
            None => {
                return Ok((
                    "Already restored".into(),
                    "All paths match their saved originals.".into(),
                ));
            }
            Some(change) if changes.next().is_none() => change.path.display().to_string(),
            Some(_) => format!("{} files", self.change_count()),
        };
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut preview = String::new();
        for change in self.changes.iter().filter(|change| change.is_change()) {
            file_preview(&mut preview, change, deadline)?;
            ensure!(
                preview.len() <= MAX_DIFF,
                "diff is too large for review. Divide the change into smaller edits"
            );
        }
        Ok((target, preview))
    }
}

impl FileChange {
    pub(in crate::workspace) fn append_text_diff(
        &self,
        preview: &mut String,
        deadline: Instant,
    ) -> Result<()> {
        file_preview(preview, self, deadline)
    }
}

fn file_preview(preview: &mut String, change: &FileChange, deadline: Instant) -> Result<()> {
    let path = change.path.display().to_string();
    let baseline = change.baseline.as_ref();
    let replacement = change.replacement.as_ref();
    let original = baseline
        .map(|version| std::str::from_utf8(&version.bytes))
        .transpose()?
        .unwrap_or_default();
    let desired = replacement
        .map(|replacement| std::str::from_utf8(&replacement.bytes))
        .transpose()?
        .unwrap_or_default();
    let old_mode = baseline.map(Version::permissions);
    let new_mode = replacement.map(|replacement| replacement.mode);
    ensure!(
        desired.len() <= MAX_FILE_BYTES && !desired.contains('\0') && !original.contains('\0'),
        "edit is not supported text or exceeds the file limit"
    );
    ensure!(
        original != desired || old_mode != new_mode,
        "file content is already identical"
    );

    let before = if baseline.is_some() {
        &path
    } else {
        "/dev/null"
    };
    let after = if replacement.is_some() {
        &path
    } else {
        "/dev/null"
    };
    if original == desired {
        writeln!(preview, "--- {before}\n+++ {after}")?;
    } else {
        let diff = TextDiff::configure()
            .deadline(deadline)
            .diff_lines(original, desired);
        write!(
            preview,
            "{}",
            diff.unified_diff().context_radius(3).header(before, after)
        )?;
    }
    if old_mode != new_mode {
        if let Some(mode) = old_mode {
            writeln!(preview, "old mode {:06o}", 0o100000 | mode)?;
        }
        if let Some(mode) = new_mode {
            writeln!(preview, "new mode {:06o}", 0o100000 | mode)?;
        }
    }
    Ok(())
}
