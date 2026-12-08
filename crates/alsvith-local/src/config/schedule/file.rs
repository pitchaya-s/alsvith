use std::{collections::BTreeSet, path::PathBuf};

use alsvith_core::is_workspace_relative;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FileTrigger {
    pub path: PathBuf,
    #[serde(default = "poll_seconds")]
    pub poll_seconds: u32,
    #[serde(default = "debounce_seconds")]
    pub debounce_seconds: u32,
    #[serde(default = "all_changes")]
    pub changes: BTreeSet<FileChange>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileChange {
    Created,
    Modified,
    Removed,
}

impl FileTrigger {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            is_workspace_relative(&self.path),
            "monitor a relative workspace file path of up to 1024 bytes"
        );
        ensure!(
            self.poll_seconds > 0,
            "a file monitor needs a positive poll interval"
        );
        Ok(())
    }

    pub(crate) fn next_poll(&self, now_ms: i64) -> Result<i64> {
        now_ms
            .checked_add(i64::from(self.poll_seconds) * 1_000)
            .context("file monitor interval is out of range")
    }

    pub(crate) fn debounce_ms(&self) -> i64 {
        i64::from(self.debounce_seconds) * 1_000
    }
}

impl FileChange {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Created => "created",
            Self::Modified => "modified",
            Self::Removed => "removed",
        }
    }

    pub(crate) fn between(previous: Option<&str>, current: Option<&str>) -> Option<Self> {
        match (previous, current) {
            (None, Some(_)) => Some(Self::Created),
            (Some(_), None) => Some(Self::Removed),
            (Some(before), Some(after)) if before != after => Some(Self::Modified),
            _ => None,
        }
    }
}

fn poll_seconds() -> u32 {
    2
}

fn debounce_seconds() -> u32 {
    1
}

fn all_changes() -> BTreeSet<FileChange> {
    [
        FileChange::Created,
        FileChange::Modified,
        FileChange::Removed,
    ]
    .into()
}
