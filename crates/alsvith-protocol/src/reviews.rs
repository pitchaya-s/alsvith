use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::TaskTarget;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewTarget {
    pub task: TaskTarget,
    pub id: Uuid,
}

#[derive(Deserialize, Serialize)]
pub struct Review {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub request_id: Uuid,
    pub sequence: i64,
    pub review: ProposedReview,
    pub approved: Option<bool>,
}

#[derive(Deserialize, Serialize)]
pub struct ProposedReview {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub tool: String,
    pub plan: Plan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember: Option<crate::ApprovalOffer>,
}

#[derive(Deserialize, Serialize)]
pub struct Plan {
    pub effect: Effect,
    pub target: String,
    pub preview: String,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    LocalCompute,
    OperatorInput,
    WorkspaceRead,
    WorkspaceEdit,
    PublicFetch,
    Process,
    Integration,
    AgentDelegation,
}
