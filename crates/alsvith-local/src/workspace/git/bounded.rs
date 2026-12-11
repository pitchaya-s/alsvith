use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    path::Path,
    process::ExitStatus,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use tokio::io::{AsyncRead, AsyncReadExt};

const OUTPUT_BYTES: usize = 4 * 1024 * 1024;
const ERROR_BYTES: usize = 16 * 1024;

pub(in crate::workspace) struct GitOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl GitOutput {
    pub(in crate::workspace) fn success(self) -> Result<Vec<u8>> {
        if self.status.success() {
            return Ok(self.stdout);
        }
        let error = String::from_utf8_lossy(&self.stderr);
        bail!("Git exited with {} · {}", self.status, error.trim());
    }

    pub(in crate::workspace) fn exists(self) -> Result<bool> {
        if self.status.code() == Some(1) {
            Ok(false)
        } else {
            self.success().map(|_| true)
        }
    }
}

/// Disable configured filter programs before a command reads or populates working files.
pub(in crate::workspace) async fn checkout_git<S: AsRef<OsStr>>(
    root: &Path,
    args: impl IntoIterator<Item = S>,
) -> Result<GitOutput> {
    let keys = git(
        root,
        [
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|smudge|process|required)$",
        ],
    )
    .await?;
    let names = if keys.status.code() == Some(1) && keys.stdout.is_empty() && keys.stderr.is_empty()
    {
        Vec::new()
    } else {
        keys.success()?
    };
    let mut overrides = Vec::<OsString>::new();
    let names = std::str::from_utf8(&names)?
        .split_terminator('\0')
        .collect::<BTreeSet<_>>();
    for key in names {
        ensure!(!key.contains('='), "Git reported an invalid filter name");
        let value = if key.ends_with(".required") {
            "false"
        } else {
            ""
        };
        overrides.push("-c".into());
        overrides.push(format!("{key}={value}").into());
    }
    overrides.extend(
        args.into_iter()
            .map(|argument| argument.as_ref().to_owned()),
    );
    git(root, overrides).await
}

pub(in crate::workspace) async fn git(
    root: &Path,
    args: impl IntoIterator<Item = impl AsRef<OsStr>>,
) -> Result<GitOutput> {
    let mut child = super::command(root)
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .args(["-c", "submodule.recurse=false"])
        .args(args)
        .spawn()
        .context("start Git")?;
    let stdout = child.stdout.take().context("Git output is unavailable")?;
    let stderr = child
        .stderr
        .take()
        .context("Git diagnostics are unavailable")?;
    let (status, stdout, stderr) = tokio::time::timeout(Duration::from_secs(120), async {
        tokio::try_join!(
            async { child.wait().await.context("wait for Git") },
            read(stdout, OUTPUT_BYTES),
            read(stderr, ERROR_BYTES),
        )
    })
    .await
    .context("Git operation timed out")??;
    Ok(GitOutput {
        status,
        stdout,
        stderr,
    })
}

async fn read(stream: impl AsyncRead + Unpin, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    stream
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(bytes.len() <= limit, "Git exceeded its output limit");
    Ok(bytes)
}
