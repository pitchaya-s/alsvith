//! Where and with what a command started by `process_run` runs.

use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

/// What a command can reach. Variants are ordered from the narrowest to the widest.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMode {
    /// A copy of the permitted workspace files. Nothing the command writes is kept.
    #[default]
    Projection,
    /// The workspace folder itself, with write access.
    Workspace,
}

/// Machine-level settings for commands. A policy decides the mode and network access.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProcessSettings {
    /// Where commands run under a policy that does not choose.
    pub mode: ProcessMode,
    /// Whether workspace commands share the host network under a policy that does not choose.
    pub network: bool,
    /// Seconds a command may run before it is stopped.
    pub timeout_seconds: u32,
    /// Bytes kept from each of standard output and standard error.
    pub output_bytes: usize,
    /// Host directories searched for a program before the system directories.
    pub path: Vec<String>,
    /// Host paths a workspace command can read, such as toolchains.
    pub read: Vec<String>,
    /// Host paths a workspace command can also change, such as build caches.
    pub write: Vec<String>,
    /// Variables set for every command.
    pub env: BTreeMap<String, String>,
    /// Variables copied from the environment Alsvith was started in.
    pub pass_env: Vec<String>,
    /// Workspace paths a workspace command can read and cannot change.
    pub protect: Vec<String>,
    /// Workspace paths a workspace command cannot see.
    pub hide: Vec<String>,
    /// Commands the model leaves running with `process_start`.
    pub background: BackgroundSettings,
}

/// Limits for commands that keep running in the background.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct BackgroundSettings {
    /// How many can run at once. 0 removes the tools that start and follow them.
    pub max_processes: u8,
    /// Seconds one may run before it is stopped.
    pub timeout_seconds: u32,
    /// The most recent output kept for each, in bytes.
    pub output_bytes: usize,
    /// Seconds `process_start` waits for a command's first output before it answers.
    pub start_seconds: u8,
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            max_processes: 4,
            timeout_seconds: 3600,
            output_bytes: 64 * 1024,
            start_seconds: 2,
        }
    }
}

impl BackgroundSettings {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.max_processes <= 16,
            "execution.process.background.max_processes must be from 0 to 16"
        );
        ensure!(
            (1..=86_400).contains(&self.timeout_seconds),
            "execution.process.background.timeout_seconds must be from 1 to 86400"
        );
        ensure!(
            (4096..=4 * 1024 * 1024).contains(&self.output_bytes),
            "execution.process.background.output_bytes must be from 4096 to 4194304"
        );
        ensure!(
            self.start_seconds <= 30,
            "execution.process.background.start_seconds must be from 0 to 30"
        );
        Ok(())
    }
}

impl Default for ProcessSettings {
    fn default() -> Self {
        Self {
            mode: ProcessMode::Projection,
            network: false,
            timeout_seconds: 120,
            output_bytes: 12 * 1024,
            path: Vec::new(),
            read: Vec::new(),
            write: Vec::new(),
            env: BTreeMap::new(),
            pass_env: Vec::new(),
            // A command that could write here could plant code that later runs unconfined.
            protect: vec![".git".into(), ".alsvith".into()],
            hide: Vec::new(),
            background: BackgroundSettings::default(),
        }
    }
}

const MAX_ENTRIES: usize = 64;

impl ProcessSettings {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            (1..=3600).contains(&self.timeout_seconds),
            "execution.process.timeout_seconds must be from 1 to 3600"
        );
        ensure!(
            (1024..=1024 * 1024).contains(&self.output_bytes),
            "execution.process.output_bytes must be from 1024 to 1048576"
        );
        for (field, paths) in [
            ("path", &self.path),
            ("read", &self.read),
            ("write", &self.write),
        ] {
            ensure!(
                paths.len() <= MAX_ENTRIES,
                "execution.process.{field} accepts up to {MAX_ENTRIES} paths"
            );
            for path in paths {
                ensure!(
                    host_path(path).is_some(),
                    "execution.process.{field} entry {path:?} must be an absolute path or start with ~/, without . or .. parts"
                );
            }
        }
        for (field, paths) in [("protect", &self.protect), ("hide", &self.hide)] {
            ensure!(
                paths.len() <= MAX_ENTRIES,
                "execution.process.{field} accepts up to {MAX_ENTRIES} paths"
            );
            for path in paths {
                ensure!(
                    workspace_path(path),
                    "execution.process.{field} entry {path:?} must be a path inside the workspace, without . or .. parts"
                );
            }
        }
        ensure!(
            self.env.len() + self.pass_env.len() <= MAX_ENTRIES,
            "execution.process.env and pass_env accept up to {MAX_ENTRIES} variables together"
        );
        for name in self.env.keys().chain(&self.pass_env) {
            ensure!(
                variable_name(name),
                "execution.process variable name {name:?} must use letters, digits and underscores and start with a letter or underscore"
            );
        }
        for (name, value) in &self.env {
            ensure!(
                value.len() <= 4096 && !value.contains('\0'),
                "execution.process.env value for {name:?} must fit within 4096 bytes"
            );
        }
        self.background.validate()
    }
}

/// Resolve a configured host path. `~/` names the home directory.
pub(crate) fn host_path(path: &str) -> Option<PathBuf> {
    let path = match path.strip_prefix("~/") {
        Some(rest) => std::env::home_dir()?.join(rest),
        None if path == "~" => std::env::home_dir()?,
        None => PathBuf::from(path),
    };
    let plain = path
        .components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    (path.is_absolute() && plain && printable(&path)).then_some(path)
}

pub(super) fn workspace_path(path: &str) -> bool {
    let path = Path::new(path);
    path.components().next().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && printable(path)
}

fn printable(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|text| text.len() <= 1024 && !text.chars().any(char::is_control))
}

fn variable_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        && name.len() <= 128
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_reject_paths_and_variables_that_could_escape_their_meaning() {
        let valid = ProcessSettings {
            path: vec!["~/.cargo/bin".into(), "/opt/tools/bin".into()],
            read: vec!["~/.rustup".into()],
            write: vec!["~/.cache/build".into()],
            env: BTreeMap::from([("CARGO_TERM_COLOR".into(), "never".into())]),
            pass_env: vec!["LANG".into()],
            hide: vec!["secrets".into(), "config/.env".into()],
            ..Default::default()
        };
        valid.validate().unwrap();
        let rejects = |change: fn(&mut ProcessSettings), expected: &str| {
            let mut settings = ProcessSettings::default();
            change(&mut settings);
            let error = settings.validate().unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        };
        rejects(|s| s.timeout_seconds = 0, "timeout_seconds");
        rejects(|s| s.output_bytes = 100, "output_bytes");
        rejects(|s| s.read = vec!["relative/tools".into()], "process.read");
        rejects(|s| s.write = vec!["/opt/../etc".into()], "process.write");
        rejects(|s| s.path = vec!["bin".into()], "process.path");
        rejects(|s| s.hide = vec!["../outside".into()], "process.hide");
        rejects(|s| s.protect = vec!["/etc".into()], "process.protect");
        rejects(|s| s.pass_env = vec!["1BAD".into()], "variable name");
        rejects(
            |s| {
                s.env.insert("A=B".into(), "x".into());
            },
            "variable name",
        );
        assert!(ProcessMode::Projection < ProcessMode::Workspace);
    }
}
