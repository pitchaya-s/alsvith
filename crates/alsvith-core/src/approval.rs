use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    Plan,
    question::{QuestionRequest, QuestionResponse},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    Allow,
    Ask,
    #[default]
    Deny,
}

impl Rule {
    pub fn intersect(self, other: Self) -> Self {
        self.max(other)
    }

    pub fn requires_review(self) -> bool {
        self == Self::Ask
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Review {
    pub id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    pub tool: String,
    pub plan: Plan,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remember: Option<Box<ApprovalOffer>>,
}

/// An action supplies the exact scope it can safely authorize again.
pub struct ApprovalSubject {
    pub fingerprint: String,
    pub summary: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ApprovalOffer {
    pub fingerprint: String,
    pub summary: String,
    pub max_seconds: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Approve,
    Decline,
    Unavailable,
}

#[async_trait]
pub trait Reviewer: Send + Sync {
    async fn review(&self, request: Review) -> Decision;

    fn accepts_questions(&self) -> bool {
        false
    }

    async fn ask_question(&self, _request: &QuestionRequest) -> QuestionResponse {
        QuestionResponse::Journal
    }
}
