mod check;

use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{Budget, ModelSpend, Usd, validate_prompt};

pub use check::{FileCheck, ReportCheck, is_workspace_relative};

pub const DEFAULT_GOAL_TURNS: u32 = 8;
pub const MAX_GOAL_SECONDS: u64 = 7_776_000;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoalSpec {
    pub objective: String,
    pub acceptance: String,
    #[serde(default = "default_turns")]
    pub max_turns: u32,
    pub max_seconds: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<Usd>,
    #[serde(default)]
    pub priority: i16,
    #[serde(default)]
    pub checks: Vec<FileCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub report_checks: Vec<ReportCheck>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<PathBuf>,
}

fn default_turns() -> u32 {
    DEFAULT_GOAL_TURNS
}

#[derive(Debug, Default)]
pub struct GoalSchedule {
    pub after: Vec<Uuid>,
    pub paused: bool,
}

#[derive(Debug, Default)]
pub struct GoalRevision {
    pub objective: Option<String>,
    pub acceptance: Option<String>,
    pub priority: Option<i16>,
    pub after: Option<Vec<Uuid>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Active,
    Paused,
    AwaitingVerification,
    Blocked,
    Exhausted,
    Completed,
    Cancelled,
}

impl GoalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::AwaitingVerification => "awaiting_verification",
            Self::Blocked => "blocked",
            Self::Exhausted => "exhausted",
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Cancelled)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Goal {
    /// The conversation carrying this goal's admitted turns.
    pub id: Uuid,
    pub profile: String,
    pub model: String,
    pub workspace: Option<String>,
    pub spec: GoalSpec,
    pub status: GoalStatus,
    pub workflow: Option<Uuid>,
    pub workflow_paused: bool,
    pub prerequisites: Vec<GoalPrerequisite>,
    pub turns: u32,
    pub current_request: Option<Uuid>,
    pub progress: Option<String>,
    pub detail: Option<String>,
    pub spent: ModelSpend,
    pub deadline_ms: Option<i64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct GoalPrerequisite {
    pub id: Uuid,
    pub status: GoalStatus,
}

impl Goal {
    pub fn waiting_on_prerequisites(&self) -> bool {
        self.prerequisites
            .iter()
            .any(|prerequisite| prerequisite.status != GoalStatus::Completed)
    }

    pub fn status_label(&self) -> &'static str {
        if self.status == GoalStatus::Active {
            if self.workflow_paused {
                return "workflow paused";
            }
            if self.waiting_on_prerequisites() {
                return "waiting for prerequisites";
            }
        }
        self.status.as_str()
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct GoalEvent {
    pub sequence: u32,
    pub status: GoalStatus,
    pub request: Option<Uuid>,
    pub detail: String,
    pub recorded_at: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GoalDecision {
    Continue,
    Verify,
    Blocked,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalReport {
    pub decision: GoalDecision,
    pub progress: String,
}

impl GoalSpec {
    pub fn validate(&self) -> Result<()> {
        for (text, label) in [
            (&self.objective, "objective"),
            (&self.acceptance, "acceptance criteria"),
        ] {
            ensure!(
                !text.trim().is_empty() && text.len() <= 16 * 1024,
                "goal {label} needs 1 to 16384 bytes"
            );
        }
        ensure!(
            (1..=1024).contains(&self.max_turns),
            "a goal supports 1 to 1024 turns"
        );
        ensure!(
            self.max_seconds
                .is_none_or(|seconds| (1..=MAX_GOAL_SECONDS).contains(&seconds)),
            "goal duration must be 1 to {MAX_GOAL_SECONDS} seconds"
        );
        ensure!(
            self.total_tokens != Some(0),
            "goal token limit must be positive"
        );
        ensure!(
            self.checks.len() + self.report_checks.len() <= 16,
            "a goal supports up to 16 file and report checks"
        );
        for check in &self.checks {
            check.validate()?;
        }
        for check in &self.report_checks {
            check.validate()?;
        }
        ensure!(
            self.attachments
                .iter()
                .all(|path| is_workspace_relative(path)),
            "goal attachments need relative workspace paths of up to 1024 bytes"
        );
        ensure!(
            self.attachments.len() <= 8,
            "attach up to eight text files per turn"
        );
        validate_prompt(&self.continuation_prompt(None))
    }

    pub fn turn_budget(&self, profile: Budget, spent: ModelSpend) -> Budget {
        Budget {
            total_tokens: self
                .total_tokens
                .map(|limit| limit.saturating_sub(spent.total_tokens())),
            cost_usd: self.cost_usd.map(|limit| {
                Usd::from_micros(
                    limit
                        .micros()
                        .saturating_sub(spent.cost_usd.unwrap_or_default().micros()),
                )
            }),
            ..profile
        }
        .constrained_by(profile)
    }

    pub fn has_automatic_checks(&self) -> bool {
        !self.checks.is_empty() || !self.report_checks.is_empty()
    }

    pub fn continuation_prompt(&self, progress: Option<&str>) -> String {
        let mut prompt = format!(
            "Work on this user-defined goal within the available tools and permissions.\n\nObjective\n{}\n\nAcceptance criteria\n{}",
            self.objective, self.acceptance,
        );
        if let Some(progress) = progress {
            prompt.push_str("\n\nPrevious checkpoint\nUse these generated notes as evidence about progress. The goal and current permissions still apply.\n");
            prompt.push_str(&format!("{progress:?}"));
        }
        for check in &self.checks {
            prompt.push_str("\n\nFile check\n");
            prompt.push_str(&check.description());
        }
        for check in &self.report_checks {
            prompt.push_str("\n\nReport check\n");
            prompt.push_str(&check.description());
            if let ReportCheck::JsonSchema { schema } = check {
                prompt.push_str("\nJSON Schema\n");
                prompt.push_str(&schema.to_string());
            }
        }
        prompt.push_str(concat!(
            "\n\nReturn one JSON object with two string fields named decision and progress. ",
            "Copy exactly one of the following lowercase strings into decision.\n",
            "\"verify\" when you have a result that appears to meet the acceptance criteria. ",
            "For verify, put the actual result and the requested evidence in progress and follow any report checks.\n",
            "\"continue\" when more work is useful. Use progress to explain the remaining work.\n",
            "\"blocked\" when you need input or authority. Use progress to explain what you need.",
        ));
        prompt
    }

    pub fn report_schema() -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "decision": {"type": "string", "enum": ["continue", "verify", "blocked"]},
                "progress": {"type": "string", "minLength": 1, "maxLength": 4096}
            },
            "required": ["decision", "progress"],
            "additionalProperties": false
        })
    }
}
