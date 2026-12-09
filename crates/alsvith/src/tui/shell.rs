//! A command of the user's own, run on the real terminal the way an editor's `:!` does.

use std::{
    env,
    io::{self, BufRead, Write},
    path::Path,
    process::ExitStatus,
};

use alsvith_local::config::ShellEscape;
use anyhow::{Context, Result};
use tokio::process::Command;

/// The command in a draft that starts with the configured prefix, when shell commands are on.
/// `Some("")` is a prefix with nothing after it.
pub(super) fn command<'a>(settings: &ShellEscape, draft: &'a str) -> Option<&'a str> {
    settings
        .enabled
        .then(|| draft.strip_prefix(settings.prefix.as_str()))
        .flatten()
        .map(str::trim)
}

/// The program and leading arguments that take the command as their last argument.
pub(super) fn argv(settings: &ShellEscape) -> Vec<String> {
    if let Some(argv) = &settings.command {
        return argv.clone();
    }
    let (variable, fallback, flag) = if cfg!(windows) {
        ("COMSPEC", "cmd", "/C")
    } else {
        ("SHELL", "sh", "-c")
    };
    let shell = env::var(variable)
        .ok()
        .filter(|shell| !shell.trim().is_empty())
        .unwrap_or_else(|| fallback.into());
    vec![shell, flag.into()]
}

/// Runs the command with the terminal and environment that Alsvith was started with, then
/// waits for Enter when `pause` is set so that the output can be read.
pub(super) async fn run(
    argv: &[String],
    command: &str,
    directory: Option<&Path>,
    pause: bool,
) -> Result<ExitStatus> {
    let (program, arguments) = argv.split_first().context("the shell command is empty")?;
    // The terminal interrupts every process in the foreground. Listening keeps the interrupt
    // from ending Alsvith, and the command decides for itself what Ctrl+C means.
    #[cfg(unix)]
    let mut interrupts = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    #[cfg(windows)]
    let mut interrupts = tokio::signal::windows::ctrl_c()?;
    let mut process = Command::new(program);
    process.args(arguments).arg(command);
    if let Some(directory) = directory {
        process.current_dir(directory);
    }
    let mut child = process
        .spawn()
        .with_context(|| format!("start {program:?}"))?;
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.context("wait for the command")?,
            _ = interrupts.recv() => {}
        }
    };
    if pause {
        let outcome = describe(status);
        tokio::task::spawn_blocking(move || {
            let mut terminal = io::stdout().lock();
            write!(terminal, "\n[{outcome}] Press Enter to return to Alsvith ")?;
            terminal.flush()?;
            io::stdin().lock().read_line(&mut String::new())
        })
        .await?
        .context("wait for Enter")?;
    }
    Ok(status)
}

/// What to tell the user about how the command ended.
pub(super) fn describe(status: ExitStatus) -> String {
    match status.code() {
        Some(0) => "Command finished".into(),
        Some(code) => format!("Command exited with status {code}"),
        None => "Command was stopped by a signal".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_a_command_only_behind_the_configured_prefix() {
        let mut settings = ShellEscape::default();
        assert_eq!(command(&settings, "!git status "), Some("git status"));
        assert_eq!(command(&settings, "! "), Some(""));
        assert_eq!(command(&settings, "git status"), None);
        assert_eq!(command(&settings, " !git status"), None);

        settings.prefix = "$ ".into();
        assert_eq!(command(&settings, "$ make\ncheck"), Some("make\ncheck"));
        assert_eq!(command(&settings, "!make"), None);

        settings.enabled = false;
        assert_eq!(command(&settings, "$ make"), None);
    }

    #[test]
    fn the_configured_program_replaces_the_login_shell() {
        let mut settings = ShellEscape::default();
        let shell = argv(&settings);
        assert_eq!(shell.len(), 2);
        assert_eq!(shell[1], if cfg!(windows) { "/C" } else { "-c" });
        settings.command = Some(vec!["bash".into(), "-lc".into()]);
        assert_eq!(argv(&settings), ["bash", "-lc"]);
    }
}
