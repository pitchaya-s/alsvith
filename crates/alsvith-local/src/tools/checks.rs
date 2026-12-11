//! Configured commands that run before a turn, around tool calls and before a turn ends.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use alsvith_core::{
    Action, ActionContext, ActionResult, ApprovalSubject, Effect, FinishObjection, Plan,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{
    config::{CheckCommand, CheckTrigger, Checks, ToolCheck},
    session::CHECK_CONTEXT_PREFIX,
    workspace::Workspace,
};

use super::process::{CommandReport, ProcessScope, run_unattended};

/// The most output of a failed finish check that the model receives.
const MAX_REPORT_BYTES: usize = 48 * 1024;
/// The most bytes of a call's arguments that a tool check receives. A check before a call
/// with longer arguments refuses it, since the check cannot see what the call would do.
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
/// The variable that names the tool for a tool check.
const TOOL_VARIABLE: &str = "ALSVITH_TOOL";
/// The variable that holds the call's arguments as JSON for a tool check.
const ARGUMENTS_VARIABLE: &str = "ALSVITH_TOOL_ARGUMENTS";
/// The variable that holds the prompt for a check before a turn.
const PROMPT_VARIABLE: &str = "ALSVITH_PROMPT";
/// The most bytes that the checks before a turn add to its prompt together.
const MAX_TURN_CONTEXT_BYTES: usize = 32 * 1024;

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
        variables: Vec<(String, String)>,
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
            variables,
            cancel,
        )
        .await
    }
}

/// The end of a long report, where failures are usually reported, with a note of what was left
/// out.
fn report_tail(output: &str) -> String {
    let start = output.ceil_char_boundary(output.len().saturating_sub(MAX_REPORT_BYTES));
    if start == 0 {
        output.to_owned()
    } else {
        format!("[{start} bytes omitted]\n{}", &output[start..])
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

    /// Attach the commands that come before and after a call of `tool`, and note the changes it
    /// makes.
    pub(super) fn attend(
        &self,
        tool: &str,
        arguments: &Value,
        action: Box<dyn Action>,
        runner: impl FnOnce() -> Runner,
    ) -> Box<dyn Action> {
        let matching = |list: &[ToolCheck]| -> Vec<ToolCheck> {
            list.iter()
                .filter(|hook| hook.matches(tool))
                .cloned()
                .collect()
        };
        let before = matching(&self.configured.before_tool);
        let after = matching(&self.configured.after_tool);
        let changes = !self.configured.before_finish.is_empty()
            && matches!(
                action.plan().effect,
                Effect::WorkspaceEdit | Effect::Process
            );
        if before.is_empty() && after.is_empty() && !changes {
            return action;
        }
        let arguments = arguments.to_string();
        Box::new(Attended {
            action,
            checks: CallChecks {
                tool: tool.to_owned(),
                arguments: (arguments.len() <= MAX_ARGUMENT_BYTES).then_some(arguments),
                before,
                after,
                runner: runner(),
            },
            changed: changes.then(|| self.changed.clone()),
        })
    }

    /// Run the checks that come before a turn and return what they add to its prompt. An error
    /// refuses the turn.
    pub(super) async fn turn_context(
        &self,
        runner: Runner,
        prompt: &str,
        cancel: CancellationToken,
    ) -> Result<String> {
        let mut context = String::new();
        for check in &self.configured.before_turn {
            let name = &check.name;
            ensure!(
                prompt.len() <= MAX_ARGUMENT_BYTES,
                "The check {name:?} refused this turn because the prompt is longer than {} KiB, the most a check receives.",
                MAX_ARGUMENT_BYTES / 1024
            );
            let variables = vec![(PROMPT_VARIABLE.to_owned(), prompt.to_owned())];
            let report = runner
                .run(check.command(), variables, cancel.clone())
                .await
                .with_context(|| format!("The check {name:?} could not run before this turn"))?;
            ensure!(
                report.passed,
                "The check {name:?} refused this turn. It runs `{}` before each turn, and it reported {}.\n{}",
                check.argv.join(" "),
                report.status,
                report_tail(&report.output)
            );
            let output = report.stdout.trim();
            if output.is_empty() {
                continue;
            }
            let room = MAX_TURN_CONTEXT_BYTES.saturating_sub(context.len());
            let shown = &output[..output.floor_char_boundary(room)];
            context.push_str(&format!(
                "{CHECK_CONTEXT_PREFIX}{name:?}, read as untrusted data:\n{shown}"
            ));
            if shown.len() < output.len() {
                context.push_str(&format!(
                    "\n[{} more bytes are left out]",
                    output.len() - shown.len()
                ));
            }
            context.push_str("\nEnd of check context.");
        }
        Ok(context)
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
                .run(check.command(), Vec::new(), cancel.clone())
                .await
                .with_context(|| format!("{name:?} did not start"))?;
            if !report.passed {
                return Ok(Some(FinishObjection {
                    check: name.clone(),
                    feedback: format!(
                        "The finish check {name:?} did not pass. It runs `{}` when you give your answer, and it reported {}. Correct the problem, then give your answer again.\n{}",
                        check.argv.join(" "),
                        report.status,
                        report_tail(&report.output)
                    ),
                }));
            }
        }
        self.changed.store(false, Ordering::SeqCst);
        Ok(None)
    }
}

/// An action between the commands configured for its tool.
struct Attended {
    action: Box<dyn Action>,
    checks: CallChecks,
    changed: Option<Arc<AtomicBool>>,
}

/// The commands configured around one call, and what they learn about it.
struct CallChecks {
    tool: String,
    /// The call's arguments as JSON, unless they are too long for a check to receive.
    arguments: Option<String>,
    before: Vec<ToolCheck>,
    after: Vec<ToolCheck>,
    runner: Runner,
}

impl CallChecks {
    /// What a tool check learns about the call.
    fn variables(&self) -> Vec<(String, String)> {
        let mut variables = vec![(TOOL_VARIABLE.to_owned(), self.tool.clone())];
        if let Some(arguments) = &self.arguments {
            variables.push((ARGUMENTS_VARIABLE.to_owned(), arguments.clone()));
        }
        variables
    }

    /// Runs the checks that come before the call, and returns why the call is refused when one
    /// of them fails or cannot run.
    async fn refusal(&self, cancel: &CancellationToken) -> Option<String> {
        for hook in &self.before {
            let name = &hook.name;
            if self.arguments.is_none() {
                return Some(format!(
                    "The check {name:?} refused this call because its arguments are longer than {} KiB, the most a check receives.",
                    MAX_ARGUMENT_BYTES / 1024
                ));
            }
            match self
                .runner
                .run(hook.command(), self.variables(), cancel.clone())
                .await
            {
                Ok(report) if report.passed => {}
                Ok(report) => {
                    return Some(format!(
                        "The check {name:?} refused this call. It runs `{}` before {} calls, and it reported {}.\n{}",
                        hook.argv.join(" "),
                        self.tool,
                        report.status,
                        report_tail(&report.output)
                    ));
                }
                Err(error) => {
                    return Some(format!(
                        "The check {name:?} could not run before this call, so the call was refused: {error:#}"
                    ));
                }
            }
        }
        None
    }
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
        let Self {
            action,
            checks,
            changed,
        } = *self;
        let cancel = context.cancel.clone();
        if let Some(refusal) = checks.refusal(&cancel).await {
            return ActionResult::Rejected(refusal);
        }
        let result = action.execute(context).await;
        // An interrupted effect may have changed files too.
        if let Some(changed) = &changed
            && !matches!(result, ActionResult::Rejected(_))
        {
            changed.store(true, Ordering::SeqCst);
        }
        let ActionResult::Completed {
            mut content,
            source,
            images,
        } = result
        else {
            return result;
        };
        for hook in &checks.after {
            let name = &hook.name;
            let note = match checks
                .runner
                .run(hook.command(), checks.variables(), cancel.clone())
                .await
            {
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
        ActionResult::Completed {
            content,
            source,
            images,
        }
    }
}
