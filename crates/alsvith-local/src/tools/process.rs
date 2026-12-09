pub(crate) mod background;
#[cfg(target_os = "linux")]
mod linux;

use std::{path::Path, sync::Arc};

use alsvith_core::{Action, ActionContext, ActionResult, ApprovalSubject, Plan};
use anyhow::Result;
use async_trait::async_trait;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    config::{ProcessMode, ProcessSettings},
    workspace::Workspace,
};

/// The most arguments one command accepts, with its program.
pub(crate) const MAX_ARGUMENTS: usize = 40;

/// Whether an argument is short enough to review and safe to display.
pub(crate) fn valid_argument(argument: &str) -> bool {
    argument.len() <= 2048 && !argument.chars().any(super::unsafe_display_character)
}

pub(super) fn valid_executable(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._+-".contains(&byte))
        && !matches!(name, "." | "..")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    argv: Vec<String>,
    #[serde(default)]
    scratch: bool,
    #[serde(default)]
    cwd: Option<String>,
}

/// What the active policy and the machine settings let a command reach.
#[derive(Clone, Default)]
pub(crate) struct ProcessScope {
    pub mode: ProcessMode,
    pub network: bool,
    pub settings: Arc<ProcessSettings>,
}

pub(super) struct ProcessAction {
    plan: Plan,
    /// Set when the command runs in the workspace itself, where a repeat is not harmless.
    subject: Option<ApprovalSubject>,
    #[cfg(target_os = "linux")]
    sandbox: linux::Sandbox,
}

impl ProcessAction {
    pub(super) fn prepare(
        workspace: &Workspace,
        request: Request,
        project_workspace: bool,
        scope: &ProcessScope,
    ) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let (plan, subject, sandbox) =
                linux::Sandbox::prepare(workspace, request, project_workspace, scope)?;
            Ok(Self {
                plan,
                subject,
                sandbox,
            })
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (
                workspace,
                request.argv,
                request.scratch,
                request.cwd,
                project_workspace,
                scope,
            );
            anyhow::bail!("contained process execution is unavailable on this platform")
        }
    }
}

#[async_trait]
impl Action for ProcessAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn approval_subject(&self) -> Option<ApprovalSubject> {
        self.subject.as_ref().map(|subject| ApprovalSubject {
            fingerprint: subject.fingerprint.clone(),
            summary: subject.summary.clone(),
        })
    }

    fn recovery_hint(&self) -> Option<String> {
        self.subject.as_ref().map(|_| {
            "This command ran in the workspace and may have changed files before it was interrupted. Inspect the workspace before running it again.".into()
        })
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        #[cfg(target_os = "linux")]
        return self.sandbox.execute(cancel).await;
        #[cfg(not(target_os = "linux"))]
        {
            let _ = cancel;
            ActionResult::Rejected(
                "contained process execution is unavailable on this platform".into(),
            )
        }
    }
}

/// Prepare a command that keeps running in the background once its call is approved.
pub(super) fn prepare_start(
    workspace: &Workspace,
    request: Request,
    project_workspace: bool,
    scope: &ProcessScope,
    processes: background::Processes,
) -> Result<Box<dyn Action>> {
    let settings = scope.settings.background.clone();
    anyhow::ensure!(
        settings.max_processes > 0,
        "background processes are turned off in execution.process.background"
    );
    processes.ensure_room(settings.max_processes)?;
    let command = request.argv.join(" ");
    // The plan states the background limit in place of the one for commands that finish.
    let mut limited = scope.clone();
    let mut process_settings = (*scope.settings).clone();
    process_settings.timeout_seconds = settings.timeout_seconds;
    limited.settings = Arc::new(process_settings);
    #[cfg(target_os = "linux")]
    {
        let (mut plan, subject, sandbox) =
            linux::Sandbox::prepare(workspace, request, project_workspace, &limited)?;
        plan.preview.push_str(
            "\nKeeps running in the background until it ends, is stopped, or the conversation closes",
        );
        let subject = subject.map(|subject| ApprovalSubject {
            fingerprint: format!("background {}", subject.fingerprint),
            summary: format!("Start {command} in the background in the workspace"),
        });
        Ok(Box::new(background::StartAction {
            plan,
            subject,
            command,
            processes,
            settings,
            sandbox,
        }))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (
            workspace,
            request,
            project_workspace,
            limited,
            command,
            processes,
        );
        anyhow::bail!("contained process execution is unavailable on this platform")
    }
}

/// The command that starts a language server in the sandbox.
pub(crate) fn language_server_command(
    root: &Path,
    argv: &[String],
    writable: &[String],
    variables: &std::collections::BTreeMap<String, String>,
    settings: &ProcessSettings,
) -> Result<tokio::process::Command> {
    #[cfg(target_os = "linux")]
    {
        linux::language_server(root, argv, writable, variables, settings)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (root, argv, writable, variables, settings);
        anyhow::bail!(
            "language servers run contained only on Linux. Set contained = false to run one directly"
        )
    }
}

/// What a command that Alsvith started by itself reported.
pub(crate) struct CommandReport {
    pub passed: bool,
    /// The exit status, or why the command was stopped.
    pub status: String,
    /// Both streams, each under a heading.
    pub output: String,
    /// Standard output alone.
    pub stdout: String,
}

/// Run a configured command in the workspace folder, inside the workspace sandbox.
///
/// An error means the command did not start.
pub(crate) async fn run_unattended(
    workspace: Workspace,
    mut scope: ProcessScope,
    argv: Vec<String>,
    cwd: Option<String>,
    timeout_seconds: Option<u32>,
    variables: Vec<(String, String)>,
    cancel: CancellationToken,
) -> Result<CommandReport> {
    scope.mode = ProcessMode::Workspace;
    if timeout_seconds.is_some() || !variables.is_empty() {
        let mut settings = (*scope.settings).clone();
        if let Some(seconds) = timeout_seconds {
            settings.timeout_seconds = seconds;
        }
        settings.env.extend(variables);
        scope.settings = Arc::new(settings);
    }
    #[cfg(target_os = "linux")]
    {
        use anyhow::Context as _;
        let request = Request {
            argv,
            scratch: false,
            cwd,
        };
        let sandbox = tokio::task::spawn_blocking(move || {
            linux::Sandbox::prepare(&workspace, request, true, &scope)
        })
        .await
        .context("command planner stopped")??
        .2;
        match sandbox.run(cancel).await {
            linux::Ended::Exited(status, streams) => Ok(CommandReport {
                passed: status.success(),
                status: status.to_string(),
                output: streams.written(),
                stdout: streams.stdout().to_owned(),
            }),
            linux::Ended::Stopped(reason, streams) => Ok(CommandReport {
                passed: false,
                status: reason,
                output: streams.written(),
                stdout: streams.stdout().to_owned(),
            }),
            linux::Ended::NotStarted(reason) | linux::Ended::Unconfirmed(reason) => {
                anyhow::bail!(reason)
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (workspace, scope, argv, cwd, variables, cancel);
        anyhow::bail!("contained process execution is unavailable on this platform")
    }
}

pub async fn sandbox_available() -> bool {
    #[cfg(target_os = "linux")]
    return linux::probe().await;
    #[cfg(not(target_os = "linux"))]
    false
}

pub(crate) fn workspace_supported(root: &Path) -> bool {
    #[cfg(target_os = "linux")]
    return linux::workspace_supported(root);
    #[cfg(not(target_os = "linux"))]
    {
        let _ = root;
        false
    }
}

/// The start and the end of a stream that may be longer than the space kept for it.
///
/// Build and test tools print the failure last, so the end matters as much as the start.
struct Capture {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    head_limit: usize,
    tail_limit: usize,
    total: usize,
}

impl Capture {
    fn new(limit: usize) -> Self {
        let head_limit = limit / 3;
        Self {
            head: Vec::new(),
            tail: Default::default(),
            head_limit,
            tail_limit: limit - head_limit,
            total: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        let start = bytes.len().min(self.head_limit - self.head.len());
        self.head.extend_from_slice(&bytes[..start]);
        let rest = &bytes[start..];
        let rest = &rest[rest.len().saturating_sub(self.tail_limit)..];
        let excess = (self.tail.len() + rest.len()).saturating_sub(self.tail_limit);
        self.tail.drain(..excess);
        self.tail.extend(rest);
    }

    fn text(self) -> String {
        let omitted = self.total - self.head.len() - self.tail.len();
        let mut text = String::from_utf8_lossy(&self.head).into_owned();
        if omitted > 0 {
            text.push_str(&format!("\n[{omitted} bytes omitted]\n"));
        }
        let (first, second) = self.tail.as_slices();
        text.push_str(&String::from_utf8_lossy(&[first, second].concat()));
        text
    }
}

#[cfg(test)]
mod tests {
    use super::Capture;

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let mut short = Capture::new(30);
        short.push(b"all of ");
        short.push(b"it fits");
        assert_eq!(short.text(), "all of it fits");

        let mut long = Capture::new(30);
        for chunk in [
            &b"0123456789"[..],
            b"abcdefghij",
            b"ABCDEFGHIJ",
            b"klmnopqrst",
            b"KLMNOPQRST",
        ] {
            long.push(chunk);
        }
        assert_eq!(
            long.text(),
            "0123456789\n[20 bytes omitted]\nklmnopqrstKLMNOPQRST"
        );

        let mut exact = Capture::new(30);
        exact.push(&[b'x'; 30]);
        assert_eq!(exact.text(), "x".repeat(30));
        let mut over = Capture::new(30);
        over.push(&[b'x'; 31]);
        assert!(over.text().contains("[1 bytes omitted]"));
    }
}
