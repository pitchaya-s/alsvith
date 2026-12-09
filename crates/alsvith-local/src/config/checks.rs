//! Commands that Alsvith runs by itself around the model's work.

use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::tools::process::{MAX_ARGUMENTS, valid_argument};

const MAX_COMMANDS: usize = 16;
const MAX_ATTEMPTS: u32 = 10;

/// Commands under `execution.checks`. Each runs in the workspace folder, inside the sandbox
/// that `execution.process` describes.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Checks {
    /// Commands run before each turn. What they print reaches the model with the prompt, and
    /// one that fails refuses the turn.
    pub before_turn: Vec<TurnCheck>,
    /// Commands run before a listed tool's call. One that fails refuses the call.
    pub before_tool: Vec<ToolCheck>,
    /// Commands run after a listed tool completes. The model reads their output.
    pub after_tool: Vec<ToolCheck>,
    /// Commands the work must pass before a turn ends.
    pub before_finish: Vec<FinishCheck>,
    /// How many times in one turn a failed finish check sends the model back to work.
    pub finish_attempts: u32,
}

impl Default for Checks {
    fn default() -> Self {
        Self {
            before_turn: Vec::new(),
            before_tool: Vec::new(),
            after_tool: Vec::new(),
            before_finish: Vec::new(),
            finish_attempts: 3,
        }
    }
}

/// One program and its arguments, started without a shell.
#[derive(Clone, Copy, Debug)]
pub struct CheckCommand<'a> {
    pub name: &'a str,
    pub argv: &'a [String],
    pub cwd: Option<&'a str>,
    pub timeout_seconds: Option<u32>,
    profiles: &'a [String],
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCheck {
    /// A short label shown to the model beside the command's output.
    pub name: String,
    /// Tool names whose calls start this command. `*` names every tool.
    pub tools: Vec<String>,
    pub argv: Vec<String>,
    /// A workspace folder to start in. Unset starts in the workspace folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Unset follows `execution.process.timeout_seconds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    /// Profiles this command applies to. Empty applies it to every profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TurnCheck {
    /// A short label shown to the model beside the command's output.
    pub name: String,
    pub argv: Vec<String>,
    /// A workspace folder to start in. Unset starts in the workspace folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Unset follows `execution.process.timeout_seconds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    /// Profiles this command applies to. Empty applies it to every profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckTrigger {
    /// A turn in which a tool changed workspace files or ran a command.
    #[default]
    Changed,
    /// Every turn.
    Always,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FinishCheck {
    /// A short label shown to the model and in the turn's outcome.
    pub name: String,
    pub argv: Vec<String>,
    /// A workspace folder to start in. Unset starts in the workspace folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Unset follows `execution.process.timeout_seconds`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u32>,
    /// Profiles this command applies to. Empty applies it to every profile.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<String>,
    /// Which turns the check applies to.
    #[serde(default)]
    pub when: CheckTrigger,
}

macro_rules! command {
    ($kind:ty) => {
        impl $kind {
            pub fn command(&self) -> CheckCommand<'_> {
                CheckCommand {
                    name: &self.name,
                    argv: &self.argv,
                    cwd: self.cwd.as_deref(),
                    timeout_seconds: self.timeout_seconds,
                    profiles: &self.profiles,
                }
            }
        }
    };
}
command!(TurnCheck);
command!(ToolCheck);
command!(FinishCheck);

impl ToolCheck {
    /// Whether a call of `tool` starts this command.
    pub fn matches(&self, tool: &str) -> bool {
        self.tools.iter().any(|name| name == tool || name == "*")
    }
}

impl Checks {
    pub fn is_empty(&self) -> bool {
        self.before_turn.is_empty()
            && self.before_tool.is_empty()
            && self.after_tool.is_empty()
            && self.before_finish.is_empty()
    }

    /// The commands that apply to `profile`.
    pub fn for_profile(&self, profile: &str) -> Self {
        let applies = |command: CheckCommand<'_>| {
            command.profiles.is_empty() || command.profiles.iter().any(|name| name == profile)
        };
        let tool_checks = |list: &[ToolCheck]| {
            list.iter()
                .filter(|hook| applies(hook.command()))
                .cloned()
                .collect()
        };
        Self {
            before_turn: self
                .before_turn
                .iter()
                .filter(|check| applies(check.command()))
                .cloned()
                .collect(),
            before_tool: tool_checks(&self.before_tool),
            after_tool: tool_checks(&self.after_tool),
            before_finish: self
                .before_finish
                .iter()
                .filter(|check| applies(check.command()))
                .cloned()
                .collect(),
            finish_attempts: self.finish_attempts,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.finish_attempts <= MAX_ATTEMPTS,
            "execution.checks.finish_attempts must be from 0 to {MAX_ATTEMPTS}"
        );
        for (field, commands) in [
            (
                "before_turn",
                self.before_turn
                    .iter()
                    .map(TurnCheck::command)
                    .collect::<Vec<_>>(),
            ),
            (
                "before_tool",
                self.before_tool.iter().map(ToolCheck::command).collect(),
            ),
            (
                "after_tool",
                self.after_tool.iter().map(ToolCheck::command).collect(),
            ),
            (
                "before_finish",
                self.before_finish
                    .iter()
                    .map(FinishCheck::command)
                    .collect(),
            ),
        ] {
            ensure!(
                commands.len() <= MAX_COMMANDS,
                "execution.checks.{field} accepts up to {MAX_COMMANDS} commands"
            );
            let mut names = BTreeSet::new();
            for command in commands {
                command.validate(field)?;
                ensure!(
                    names.insert(command.name),
                    "execution.checks.{field} names {:?} more than once",
                    command.name
                );
            }
        }
        for (field, hooks) in [
            ("before_tool", &self.before_tool),
            ("after_tool", &self.after_tool),
        ] {
            for hook in hooks {
                let name = &hook.name;
                ensure!(
                    !hook.tools.is_empty() && hook.tools.len() <= 64,
                    "execution.checks.{field} {name:?} needs 1 to 64 tool names in tools"
                );
                for tool in &hook.tools {
                    ensure!(
                        tool == "*"
                            || (!tool.is_empty()
                                && tool.len() <= 128
                                && tool.bytes().all(|byte| {
                                    byte.is_ascii_alphanumeric() || b"_-.".contains(&byte)
                                })),
                        "execution.checks.{field} {name:?} lists {tool:?}, which is not a tool name or *"
                    );
                }
            }
        }
        Ok(())
    }
}

impl CheckCommand<'_> {
    fn validate(&self, field: &str) -> Result<()> {
        let name = self.name;
        ensure!(
            !name.is_empty()
                && name.len() <= 40
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte)),
            "execution.checks.{field} name {name:?} must be 1 to 40 letters, digits, hyphens or underscores"
        );
        ensure!(
            self.argv.first().is_some_and(|program| !program.is_empty())
                && self.argv.len() <= MAX_ARGUMENTS
                && self.argv.iter().all(|argument| valid_argument(argument)),
            "execution.checks.{field} {name:?} needs argv with a program and up to {} arguments",
            MAX_ARGUMENTS - 1
        );
        ensure!(
            self.timeout_seconds
                .is_none_or(|seconds| (1..=3600).contains(&seconds)),
            "execution.checks.{field} {name:?} timeout_seconds must be from 1 to 3600"
        );
        ensure!(
            self.cwd.is_none_or(super::process::workspace_path),
            "execution.checks.{field} {name:?} cwd must be a folder inside the workspace, without . or .. parts"
        );
        for profile in self.profiles {
            super::validate_id(profile)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn checks(value: serde_json::Value) -> Result<Checks> {
        let checks: Checks = serde_json::from_value(value)?;
        checks.validate()?;
        Ok(checks)
    }

    #[test]
    fn commands_are_bounded_named_once_and_filtered_by_profile() {
        let configured = checks(json!({
            "before_tool": [
                {"name": "guard", "tools": ["*"], "argv": ["./guard"], "profiles": ["release"]},
            ],
            "after_tool": [
                {"name": "format", "tools": ["files_edit"], "argv": ["cargo", "fmt"]},
                {"name": "lint", "tools": ["files_edit"], "argv": ["ruff", "check"], "profiles": ["python"]},
            ],
            "before_finish": [
                {"name": "tests", "argv": ["cargo", "test"], "timeout_seconds": 900, "cwd": "crates/app"},
                {"name": "audit", "argv": ["cargo", "audit"], "when": "always", "profiles": ["release"]},
            ],
        }))
        .unwrap();
        assert_eq!(configured.finish_attempts, 3);
        assert_eq!(configured.before_finish[0].when, CheckTrigger::Changed);
        let code = configured.for_profile("code");
        assert_eq!(code.after_tool.len(), 1);
        assert_eq!(code.before_finish.len(), 1);
        assert_eq!(configured.for_profile("release").before_finish.len(), 2);
        assert!(code.before_tool.is_empty());
        let guard = &configured.for_profile("release").before_tool[0];
        assert!(guard.matches("files_edit") && guard.matches("mcp_server_tool"));
        assert!(configured.after_tool[0].matches("files_edit"));
        assert!(!configured.after_tool[0].matches("files_patch"));
        assert!(Checks::default().is_empty() && !code.is_empty());

        for (invalid, reason) in [
            (
                json!({"before_finish": [{"name": "tests", "argv": []}]}),
                "needs argv",
            ),
            (
                json!({"before_finish": [{"name": "run tests", "argv": ["true"]}]}),
                "must be 1 to 40",
            ),
            (
                json!({"before_finish": [{"name": "a", "argv": ["true"]}, {"name": "a", "argv": ["true"]}]}),
                "more than once",
            ),
            (
                json!({"before_finish": [{"name": "a", "argv": ["true"], "cwd": "../other"}]}),
                "inside the workspace",
            ),
            (
                json!({"before_finish": [{"name": "a", "argv": ["true"], "timeout_seconds": 0}]}),
                "from 1 to 3600",
            ),
            (
                json!({"after_tool": [{"name": "a", "argv": ["true"], "tools": []}]}),
                "tool names",
            ),
            (
                json!({"before_tool": [{"name": "a", "argv": ["true"], "tools": ["files*"]}]}),
                "not a tool name or *",
            ),
            (
                json!({"before_tool": [{"name": "a", "argv": ["true"]}]}),
                "missing field",
            ),
            (json!({"finish_attempts": 11}), "from 0 to 10"),
        ] {
            let error = checks(invalid).unwrap_err().to_string();
            assert!(error.contains(reason), "{error}");
        }
        assert!(
            checks(json!({"before_finish": [{"name": "a", "argv": ["true"], "shell": true}]}))
                .is_err()
        );
    }
}
