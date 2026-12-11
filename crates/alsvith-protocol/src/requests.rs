use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Recipient {
    pub instance: Uuid,
    pub profile: String,
    pub model: String,
    pub workspace: Option<String>,
    pub workspace_shared: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Submission {
    pub request: Uuid,
    pub resume: Option<Uuid>,
    pub recipient: Recipient,
    pub prompt: String,
    #[serde(default)]
    pub attachments: Vec<PathBuf>,
    #[serde(default)]
    pub output_schema: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steer_run: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub planning: bool,
    /// An existing draft to revise in planning mode or apply in execution mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_plan: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_review: Option<Box<GitReviewTarget>>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GitReviewTarget {
    WorkingTree,
    Base(String),
    Commit(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Queued,
    Running,
    Completed,
    Blocked,
    Cancelled,
    Failed,
    NeedsReconciliation,
    Interrupted,
}

impl Status {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
            Self::Failed => "failed",
            Self::NeedsReconciliation => "needs_reconciliation",
            Self::Interrupted => "interrupted",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Receipt {
    pub request_id: Uuid,
    pub session_id: Uuid,
    pub profile: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    pub status: Status,
    pub background: bool,
    pub cancel_requested: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pause_requested: bool,
    pub first_sequence: Option<i64>,
    pub last_sequence: Option<i64>,
    pub detail: Option<String>,
}

impl Receipt {
    pub fn target(&self) -> TaskTarget {
        TaskTarget {
            session_id: self.session_id,
            request_id: self.request_id,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TaskTarget {
    pub session_id: Uuid,
    pub request_id: Uuid,
}
