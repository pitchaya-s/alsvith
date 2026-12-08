use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApprovalOffer {
    pub summary: String,
    pub max_seconds: u32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    Request,
    #[default]
    Session,
}

impl GrantScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Request => "request",
            Self::Session => "conversation",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RememberApproval {
    pub scope: GrantScope,
    pub seconds: u32,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantState {
    Active,
    Expired,
    Revoked,
    RequestSettled,
}

impl GrantState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Active => "Active",
            Self::Expired => "Expired",
            Self::Revoked => "Revoked",
            Self::RequestSettled => "Request settled",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ApprovalGrant {
    pub id: Uuid,
    pub session_id: Uuid,
    pub request_id: Uuid,
    pub profile: String,
    pub agent: Option<String>,
    pub tool: String,
    pub summary: String,
    pub scope: GrantScope,
    pub state: GrantState,
    pub expires_at: i64,
    pub uses: u32,
}

impl ApprovalGrant {
    pub fn seconds_left(&self) -> u64 {
        use std::time::{SystemTime, UNIX_EPOCH};
        if self.state != GrantState::Active {
            return 0;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        (self.expires_at.max(0) as u64).saturating_sub(now)
    }
}
