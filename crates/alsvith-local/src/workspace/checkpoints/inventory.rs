use std::{
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

use crate::tools::unsafe_display_character;

use super::super::{Workspace, missing_path, normal_path};

pub(super) struct Inventory {
    pub git_head: Option<String>,
    pub paths: Vec<PathBuf>,
}

impl Inventory {
    pub(super) async fn inspect(
        workspace: &Workspace,
        include_paths: bool,
        scan_limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        workspace.validate_scope()?;
        let root = workspace.root();
        let repository = root
            .ancestors()
            .any(|path| path.join(".git").symlink_metadata().is_ok());
        if !repository {
            let paths = if include_paths {
                let workspace = workspace.clone();
                let cancel = cancel.clone();
                tokio::task::spawn_blocking(move || workspace.checkpoint_paths(scan_limit, &cancel))
                    .await
                    .context("checkpoint inventory worker stopped")??
            } else {
                Vec::new()
            };
            return Ok(Self {
                git_head: None,
                paths,
            });
        }
        let (status, output) = git(root, &["rev-parse", "--show-toplevel"], 4096, cancel).await?;
        ensure!(status.success(), "Git could not inspect this worktree");
        let top = Path::new(std::str::from_utf8(&output)?.trim_end_matches('\n'));
        ensure!(
            top.is_absolute() && root.starts_with(top),
            "Git worktree is outside the selected workspace ancestry"
        );
        let (status, output) = git(
            root,
            &["rev-parse", "--verify", "--quiet", "HEAD"],
            160,
            cancel,
        )
        .await?;
        let git_head = if status.success() {
            let head = std::str::from_utf8(&output)?.trim();
            ensure!(
                (head.len() == 40 || head.len() == 64)
                    && head.bytes().all(|b| b.is_ascii_hexdigit()),
                "invalid Git HEAD"
            );
            Some(head.to_owned())
        } else {
            ensure!(
                status.code() == Some(1) && output.is_empty(),
                "could not identify the worktree's Git HEAD"
            );
            None
        };
        let mut paths = Vec::new();
        if include_paths {
            let cap = (scan_limit * 1025).min(32 * 1024 * 1024);
            let (status, list) = git(
                root,
                &[
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "--",
                    ".",
                ],
                cap,
                cancel,
            )
            .await?;
            ensure!(
                status.success(),
                "Git could not list the worktree's checkpoint paths"
            );
            ensure!(
                list.is_empty() || list.last() == Some(&0),
                "incomplete Git checkpoint inventory"
            );
            for (position, part) in list
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .enumerate()
            {
                ensure!(
                    position < scan_limit,
                    "workspace checkpoint scan exceeded workspace.source_scan_limit"
                );
                let Ok(name) = std::str::from_utf8(part) else {
                    continue;
                };
                if name.len() > 1024 || name.chars().any(unsafe_display_character) {
                    continue;
                }
                let path = Path::new(name);
                if normal_path(path).as_deref() != Some(path)
                    || workspace.excluded(path)
                    || workspace.path_read(path) != Rule::Allow
                {
                    continue;
                }
                paths.push(path.to_owned());
            }
            paths.sort();
            paths.dedup();
        }
        Ok(Self { git_head, paths })
    }
}

pub(super) fn regular_file(workspace: &Workspace, path: &Path) -> Result<bool> {
    #[cfg(unix)]
    {
        use rustix::fs::{AtFlags, FileType, statat};
        let (directory, name) = match workspace.parent(path) {
            Ok(parent) => parent,
            Err(error) if missing_path(&error) => return Ok(false),
            Err(error) => return Err(error),
        };
        let stat = match statat(&directory, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(rustix::io::Errno::NOENT) => return Ok(false),
            Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
        };
        Ok(FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile && stat.st_nlink == 1)
    }
    #[cfg(not(unix))]
    {
        let _ = (workspace, path);
        anyhow::bail!("anchored workspace access is unavailable on this platform")
    }
}

async fn git(
    root: &Path,
    args: &[&str],
    limit: usize,
    cancel: &CancellationToken,
) -> Result<(ExitStatus, Vec<u8>)> {
    let mut command = Command::new("git");
    command
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", Path::new("/dev/null"))
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .arg("-C")
        .arg(root)
        .args(args)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    let result = async {
        let mut child = command
            .spawn()
            .context("start Git for workspace checkpoint discovery")?;
        let output = child
            .stdout
            .take()
            .context("Git inventory output is unavailable")?;
        let mut bytes = Vec::new();
        output
            .take((limit + 1) as u64)
            .read_to_end(&mut bytes)
            .await?;
        ensure!(
            bytes.len() <= limit,
            "Git checkpoint inventory exceeds the output limit"
        );
        let status = child.wait().await?;
        Ok((status, bytes))
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => anyhow::bail!("checkpoint cancelled"),
        completed = tokio::time::timeout(Duration::from_secs(15), result) => {
            completed.context("Git checkpoint discovery timed out")?
        }
    }
}
