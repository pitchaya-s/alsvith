//! A command of the user's own, run on the real terminal the way an editor's `:!` does.

use std::{
    env,
    io::{self, BufRead, Write},
    path::Path,
    process::{ExitStatus, Stdio},
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use alsvith_local::config::ShellEscape;
use anyhow::{Context, Result};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    process::Command,
};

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

/// The most output kept for the draft. A longer output keeps its end, where errors usually are.
const MAX_SHARED_BYTES: usize = 32 * 1024;
/// How long output may still arrive after the command ends.
const OUTPUT_GRACE: Duration = Duration::from_secs(2);

/// How a command ended, and its output when it was shared.
pub(super) struct Finished {
    pub status: ExitStatus,
    pub output: Option<String>,
}

/// Runs the command with the terminal and environment that Alsvith was started with, then
/// waits for Enter when `pause` is set so that the output can be read. With `share`, the
/// output also goes to a pipe and is kept for the draft, while it still appears on the
/// terminal.
pub(super) async fn run(
    argv: &[String],
    command: &str,
    directory: Option<&Path>,
    pause: bool,
    share: bool,
) -> Result<Finished> {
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
    if share {
        process.stdout(Stdio::piped()).stderr(Stdio::piped());
    }
    let mut child = process
        .spawn()
        .with_context(|| format!("start {program:?}"))?;
    let kept = Arc::new(Mutex::new(Vec::new()));
    let copies = [
        child
            .stdout
            .take()
            .map(|out| tokio::spawn(copy(out, tokio::io::stdout(), kept.clone()))),
        child
            .stderr
            .take()
            .map(|out| tokio::spawn(copy(out, tokio::io::stderr(), kept.clone()))),
    ];
    let status = loop {
        tokio::select! {
            status = child.wait() => break status.context("wait for the command")?,
            _ = interrupts.recv() => {}
        }
    };
    for mut copy in copies.into_iter().flatten() {
        // A process that the command left running can hold the output open. What arrived
        // is kept, and nothing more is written over the conversation.
        match tokio::time::timeout(OUTPUT_GRACE, &mut copy).await {
            Ok(copied) => copied.context("copy the command's output")??,
            Err(_) => copy.abort(),
        }
    }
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
    let output = share.then(|| {
        let kept = std::mem::take(&mut *kept.lock().unwrap_or_else(PoisonError::into_inner));
        String::from_utf8_lossy(&kept).into_owned()
    });
    Ok(Finished { status, output })
}

/// Writes what the command prints to the terminal and keeps the last `MAX_SHARED_BYTES`.
async fn copy(
    mut from: impl AsyncRead + Unpin,
    mut to: impl AsyncWrite + Unpin,
    kept: Arc<Mutex<Vec<u8>>>,
) -> Result<()> {
    let mut buffer = [0; 8192];
    loop {
        let read = from
            .read(&mut buffer)
            .await
            .context("read the command's output")?;
        if read == 0 {
            return Ok(());
        }
        to.write_all(&buffer[..read]).await?;
        to.flush().await?;
        let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.extend_from_slice(&buffer[..read]);
        let excess = kept.len().saturating_sub(MAX_SHARED_BYTES);
        kept.drain(..excess);
    }
}

/// The placeholder and the text that stands behind it in the draft for a shared output.
pub(super) fn shared(
    command: &str,
    output: &str,
    status: ExitStatus,
    template: &str,
) -> (String, String) {
    let line = command.lines().next().unwrap_or_default();
    let shown = match line.char_indices().nth(40) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None if line.len() < command.trim_end().len() => format!("{line}…"),
        None => line.to_owned(),
    };
    let output = output.trim_end();
    let lines = output.lines().count();
    let placeholder = template
        .replace("{command}", &shown)
        .replace("{lines}", &lines.to_string());
    let ending = match status.code() {
        Some(0) => "finished".to_owned(),
        Some(code) => format!("exited with status {code}"),
        None => "was stopped by a signal".to_owned(),
    };
    let text = format!("Output of the command `{command}`, which {ending}:\n{output}\n");
    (placeholder, text)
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

    #[cfg(unix)]
    #[test]
    fn shared_output_names_the_command_and_how_it_ended() {
        use std::os::unix::process::ExitStatusExt;
        let template = "[Output of {command} +{lines} lines]";
        let (placeholder, text) = shared(
            "git status",
            "On branch main\nclean\n",
            ExitStatus::from_raw(0),
            template,
        );
        assert_eq!(placeholder, "[Output of git status +2 lines]");
        assert_eq!(
            text,
            "Output of the command `git status`, which finished:\nOn branch main\nclean\n"
        );
        let long = "x".repeat(60);
        let (placeholder, text) = shared(&long, "no", ExitStatus::from_raw(256), template);
        assert_eq!(
            placeholder,
            format!("[Output of {}… +1 lines]", "x".repeat(40))
        );
        assert!(text.contains("which exited with status 1:"));
        let (placeholder, _) = shared("make\ncheck", "ok", ExitStatus::from_raw(0), template);
        assert_eq!(placeholder, "[Output of make… +1 lines]");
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
