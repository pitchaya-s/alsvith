use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::TaskTarget;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPhase {
    Drafting,
    Interrupted,
    Unavailable,
    Ready,
    Revising,
    Superseded,
    Applied,
    Discarded,
}

impl PlanPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Drafting => "Drafting",
            Self::Interrupted => "Interrupted",
            Self::Unavailable => "No draft",
            Self::Ready => "Ready to review",
            Self::Revising => "Revision pending",
            Self::Superseded => "Superseded",
            Self::Applied => "Execution admitted",
            Self::Discarded => "Discarded",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlanSummary {
    pub target: TaskTarget,
    pub title: String,
    pub phase: PlanPhase,
    pub previous: Option<Uuid>,
    pub sequence: Option<i64>,
    pub execution: Option<Uuid>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PlanDraft {
    pub summary: PlanSummary,
    pub markdown: Option<String>,
}
