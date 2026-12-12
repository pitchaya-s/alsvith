use std::path::{Component, Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// The most folders a session can read beside its workspace.
pub const MAX_FOLDERS: usize = 8;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkspaceConfig {
    pub root: WorkspaceRoot,
    pub share: bool,
    pub list_scope: ListScope,
    pub exclude: Vec<String>,
    pub instructions: Vec<String>,
    /// Include the workspace's own guide as guidance when one exists.
    pub discover_instructions: bool,
    /// Paths in the workspace to try in order. The first one with text is the guide.
    pub guide_names: Vec<String>,
    /// The most bytes of the guide to include before it is cut at a line.
    pub guide_max_bytes: usize,
    /// Send a subfolder's guide, found by the file names in `guide_names`, with the model's
    /// first read of a file below it.
    pub folder_guides: bool,
    pub respect_gitignore: bool,
    pub source_scan_limit: usize,
    pub edit_history: EditHistory,
    pub checkpoints: CheckpointLimits,
    /// Folders outside the workspace that the file tools can read, each by its folder name.
    #[serde(deserialize_with = "super::list")]
    pub folders: Vec<PathBuf>,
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
            guide_names: vec!["AGENTS.md".into(), "CLAUDE.md".into()],
            guide_max_bytes: 32 * 1024,
            folder_guides: true,
            respect_gitignore: true,
            source_scan_limit: 100_000,
            edit_history: EditHistory::default(),
            checkpoints: CheckpointLimits::default(),
            folders: Vec::new(),
        }
    }
}

impl WorkspaceConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            (1..=1_000_000).contains(&self.source_scan_limit),
            "workspace.source_scan_limit must be from 1 to 1000000"
        );
        ensure!(
            self.guide_names.len() <= 8,
            "workspace.guide_names holds at most 8 paths"
        );
        for (index, name) in self.guide_names.iter().enumerate() {
            let inside = !name.is_empty()
                && name.len() <= 255
                && Path::new(name)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)));
            ensure!(
                inside && !self.guide_names[..index].contains(name),
                "workspace.guide_names needs distinct paths inside the workspace of up to 255 bytes, not {name:?}"
            );
        }
        ensure!(
            (256..=1024 * 1024).contains(&self.guide_max_bytes),
            "workspace.guide_max_bytes must be from 256 bytes to 1 MiB"
        );
        ensure!(
            self.folders.len() <= MAX_FOLDERS,
            "workspace.folders holds at most {MAX_FOLDERS} folders"
        );
        ensure!(
            self.folders.iter().all(|path| !path.as_os_str().is_empty()),
            "workspace.folders cannot hold an empty path"
        );
        self.checkpoints.validate()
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
    fn validate(self) -> Result<()> {
        ensure!(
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
