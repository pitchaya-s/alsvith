use crate::session::RequestStatus;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    SupervisorStarted,
    SessionCreated,
    TurnStarted,
    TurnCompleted,
    TurnBlocked,
    TurnCancelled,
    TurnFailed,
    TurnNeedsReconciliation,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SupervisorStarted => "supervisor_started",
            Self::SessionCreated => "session_created",
            Self::TurnStarted => "turn_started",
            Self::TurnCompleted => "turn_completed",
            Self::TurnBlocked => "turn_blocked",
            Self::TurnCancelled => "turn_cancelled",
            Self::TurnFailed => "turn_failed",
            Self::TurnNeedsReconciliation => "turn_needs_reconciliation",
        }
    }

    pub(crate) fn for_outcome(status: RequestStatus) -> Option<Self> {
        match status {
            RequestStatus::Completed => Some(Self::TurnCompleted),
            RequestStatus::Blocked => Some(Self::TurnBlocked),
            RequestStatus::Cancelled => Some(Self::TurnCancelled),
            RequestStatus::Failed => Some(Self::TurnFailed),
            RequestStatus::NeedsReconciliation => Some(Self::TurnNeedsReconciliation),
            RequestStatus::Queued | RequestStatus::Running | RequestStatus::Interrupted => None,
        }
    }
}

/// Metadata committed with a source event. This view carries no journal content.
#[derive(Clone, Debug, Serialize)]
pub struct AutomationEvent {
    pub id: i64,
    pub kind: EventKind,
    pub recorded_ms: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub journal_sequence: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supervisor_id: Option<Uuid>,
}
