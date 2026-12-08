//! Configured commands that run after tool calls and before a turn ends.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use alsvith_core::{
    Action, ActionContext, ActionResult, ApprovalSubject, Effect, FinishObjection, Plan,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::{
    config::{AfterTool, CheckCommand, CheckTrigger, Checks},
    workspace::Workspace,
};

use super::process::{CommandReport, ProcessScope, run_unattended};

/// The most output of a failed finish check that the model receives.
const MAX_REPORT_BYTES: usize = 48 * 1024;

/// The configured checks and whether the current turn has changed anything yet.
#[derive(Clone, Default)]
pub(super) struct SessionChecks {
    configured: Arc<Checks>,
    /// Set when a tool changed files or ran a command, and cleared once the checks pass.
    /// Shared by the copies of one turn's toolbox.
    changed: Arc<AtomicBool>,
}

/// Where configured commands run.
#[derive(Clone)]
pub(super) struct Runner {
    pub workspace: Option<Workspace>,
    pub scope: ProcessScope,
    pub available: bool,
}

impl Runner {
    async fn run(
        &self,
        command: CheckCommand<'_>,
        cancel: CancellationToken,
    ) -> Result<CommandReport> {
        let workspace = self
            .workspace
            .clone()
            .context("configured commands need a workspace")?;
        ensure!(
            self.available,
            "contained command execution is unavailable. Run alsvth doctor"
        );
        run_unattended(
            workspace,
            self.scope.clone(),
            command.argv.to_vec(),
            command.cwd.map(str::to_owned),
            command.timeout_seconds,
            cancel,
        )
        .await
    }
}

impl SessionChecks {
    pub(super) fn new(configured: Checks) -> Self {
        Self {
            configured: Arc::new(configured),
            changed: Arc::default(),
        }
    }

    /// The same checks with a record of changes that starts empty.
    pub(super) fn for_turn(&self) -> Self {
        Self {
            configured: self.configured.clone(),
            changed: Arc::default(),
        }
    }

    pub(super) fn attempts(&self) -> u32 {
        self.configured.finish_attempts
    }

    pub(super) fn mark_changed(&self) {
        self.changed.store(true, Ordering::SeqCst);
    }

    /// Attach the commands that follow `tool`, and note the changes it makes.
    pub(super) fn attend(
        &self,
        tool: &str,
        action: Box<dyn Action>,
        runner: impl FnOnce() -> Runner,
    ) -> Box<dyn Action> {
        let commands: Vec<AfterTool> = self
            .configured
            .after_tool
            .iter()
            .filter(|hook| hook.tools.iter().any(|name| name == tool))
            .cloned()
            .collect();
        let changes = !self.configured.before_finish.is_empty()
            && matches!(
                action.plan().effect,
                Effect::WorkspaceEdit | Effect::Process
            );
        if commands.is_empty() && !changes {
            return action;
        }
        Box::new(Attended {
            action,
            commands,
            changed: changes.then(|| self.changed.clone()),
            runner: runner(),
        })
    }

    /// Run the finish checks that apply to this turn and report the first that fails.
    pub(super) async fn review(
        &self,
        runner: Runner,
        cancel: CancellationToken,
    ) -> Result<Option<FinishObjection>> {
        let changed = self.changed.load(Ordering::SeqCst);
        for check in &self.configured.before_finish {
            if check.when == CheckTrigger::Changed && !changed {
                continue;
            }
            let name = &check.name;
            let report = runner
                .run(check.command(), cancel.clone())
                .await
                .with_context(|| format!("{name:?} did not start"))?;
            if !report.passed {
                // Failures are usually reported last, so a long report keeps its end.
                let output = &report.output;
                let start =
                    output.ceil_char_boundary(output.len().saturating_sub(MAX_REPORT_BYTES));
                let omitted = if start == 0 {
                    String::new()
                } else {
                    format!("[{start} bytes omitted]\n")
                };
                return Ok(Some(FinishObjection {
                    check: name.clone(),
                    feedback: format!(
                        "The finish check {name:?} did not pass. It runs `{}` when you give your answer, and it reported {}. Correct the problem, then give your answer again.\n{omitted}{}",
                        check.argv.join(" "),
                        report.status,
                        &output[start..]
                    ),
                }));
            }
        }
        self.changed.store(false, Ordering::SeqCst);
        Ok(None)
    }
}

/// An action followed by the commands configured for its tool.
struct Attended {
    action: Box<dyn Action>,
    commands: Vec<AfterTool>,
    changed: Option<Arc<AtomicBool>>,
    runner: Runner,
}

#[async_trait]
impl Action for Attended {
    fn plan(&self) -> &Plan {
        self.action.plan()
    }

    fn approval_subject(&self) -> Option<ApprovalSubject> {
        self.action.approval_subject()
    }

    fn recovery_hint(&self) -> Option<String> {
        self.action.recovery_hint()
    }

    async fn execute(self: Box<Self>, context: ActionContext) -> ActionResult {
        let cancel = context.cancel.clone();
        let result = self.action.execute(context).await;
        // An interrupted effect may have changed files too.
        if let Some(changed) = &self.changed
            && !matches!(result, ActionResult::Rejected(_))
        {
            changed.store(true, Ordering::SeqCst);
        }
        let ActionResult::Completed {
            mut content,
            source,
        } = result
        else {
            return result;
        };
        for hook in &self.commands {
            let name = &hook.name;
            let note = match self.runner.run(hook.command(), cancel.clone()).await {
                Ok(report) => format!(
                    "\n\n[{name} ran `{}` after this call: {}]\n{}",
                    hook.argv.join(" "),
                    report.status,
                    report.output
                ),
                Err(error) => format!("\n\n[{name} could not run after this call: {error:#}]"),
            };
            content.push_str(note.trim_end());
        }
        ActionResult::Completed { content, source }
    }
}
