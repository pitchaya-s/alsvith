mod bounded;

use std::{path::Path, process::Stdio};

use tokio::process::Command;

pub(super) use bounded::{GitOutput, checkout_git, git};

pub(super) fn command(root: &Path) -> Command {
    let mut git = Command::new("git");
    git.env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-optional-locks",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .arg("-C")
        .arg(root)
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(path) = std::env::var_os("PATH") {
        git.env("PATH", path);
    }
    git
}
