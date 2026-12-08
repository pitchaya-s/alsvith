use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub root: WorkspaceRoot,
    pub share: bool,
    pub list_scope: ListScope,
    pub exclude: Vec<String>,
    pub instructions: Vec<String>,
    /// Include `AGENTS.md` from the workspace root as guidance when it exists.
    pub discover_instructions: bool,
    pub source_scan_limit: usize,
    pub edit_history: EditHistory,
    pub checkpoints: CheckpointLimits,
}

impl Default for WorkspaceConfig {
    fn default() -> Self {
        Self {
            root: WorkspaceRoot::Directory(PathBuf::from(".")),
            share: true,
            list_scope: ListScope::Workspace,
            exclude: Vec::new(),
            instructions: Vec::new(),
            discover_instructions: true,
            source_scan_limit: 100_000,
            edit_history: EditHistory::default(),
            checkpoints: CheckpointLimits::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CheckpointLimits {
    pub max_paths: u32,
    pub max_file_bytes: u32,
    pub max_bytes: u32,
    pub max_store_bytes: u32,
}

impl Default for CheckpointLimits {
    fn default() -> Self {
        Self {
            max_paths: 8_192,
            max_file_bytes: 4 * 1024 * 1024,
            max_bytes: 64 * 1024 * 1024,
            max_store_bytes: 512 * 1024 * 1024,
        }
    }
}

impl CheckpointLimits {
    pub(crate) fn validate(self) -> anyhow::Result<()> {
        anyhow::ensure!(
            (1..=32_768).contains(&self.max_paths)
                && (1..=32 * 1024 * 1024).contains(&self.max_file_bytes)
                && self.max_file_bytes <= self.max_bytes
                && self.max_bytes <= 512 * 1024 * 1024
                && self.max_bytes <= self.max_store_bytes,
            "workspace.checkpoints requires 1 to 32768 paths, a file limit up to 32 MiB, and a snapshot limit up to 512 MiB within the store limit"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct EditHistory {
    pub enabled: bool,
    pub max_entries: u32,
    pub max_bytes: u32,
}

impl Default for EditHistory {
    fn default() -> Self {
        Self {
            enabled: true,
            max_entries: 128,
            max_bytes: 64 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum WorkspaceRoot {
    Directory(PathBuf),
    Enabled(bool),
}

impl WorkspaceRoot {
    pub(crate) fn path(&self) -> Option<&Path> {
        match self {
            Self::Directory(path) => Some(path),
            Self::Enabled(true) => Some(Path::new(".")),
            Self::Enabled(false) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ListScope {
    Session,
    Workspace,
    Global,
}
