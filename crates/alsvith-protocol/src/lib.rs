mod activity;
mod events;
mod grants;
mod plans;
mod questions;
mod requests;
mod reviews;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub use events::{Observation, Watch};
pub use grants::{ApprovalGrant, ApprovalOffer, GrantScope, GrantState, RememberApproval};
pub use plans::{PlanDraft, PlanPhase, PlanSummary};
pub use questions::{QuestionRecord, QuestionSummary, QuestionTarget};
pub use requests::{GitReviewTarget, Receipt, Recipient, Status, Submission, TaskTarget};
pub use reviews::{Effect, Plan, ProposedReview, Review, ReviewTarget};

pub const MAX_COMMAND_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_REPLY_BYTES: usize = 2 * 1024 * 1024;
/// How long either end waits for the other to connect, or to read or write one frame.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    Describe,
    Submit {
        submission: Submission,
    },
    Status {
        request: Uuid,
    },
    Cancel {
        request: Uuid,
    },
    Pause {
        request: Uuid,
        paused: bool,
    },
    Activity {
        session: Uuid,
    },
    ListReviews {
        session: Uuid,
    },
    ShowReview {
        id: Uuid,
    },
    DecideReview {
        id: Uuid,
        approved: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        remember: Option<RememberApproval>,
    },
    ListApprovalGrants {
        session: Uuid,
    },
    RevokeApprovalGrant {
        id: Uuid,
    },
    ListQuestions {
        session: Uuid,
    },
    ShowQuestion {
        id: Uuid,
    },
    ReplyToQuestion {
        id: Uuid,
        reply: serde_json::Value,
    },
    ListPlans {
        session: Uuid,
    },
    ShowPlan {
        id: Uuid,
    },
    DiscardPlan {
        id: Uuid,
    },
    Watch {
        watch: Watch,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum Reply {
    Recipient(Recipient),
    Receipt(Receipt),
    Activity(SessionActivity),
    Reviews(Vec<Review>),
    Review(Review),
    ApprovalGrants(Vec<ApprovalGrant>),
    ApprovalGrant(ApprovalGrant),
    Questions(Vec<QuestionRecord>),
    Question(QuestionRecord),
    Plans(Vec<PlanSummary>),
    Plan(PlanDraft),
    Event(Observation),
    End,
    Error { message: String },
}
pub use activity::{ReviewSummary, SessionActivity, TaskActivity, TaskPhase};
