use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{QuestionSummary, Receipt, ReviewTarget, TaskTarget};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct SessionActivity {
    pub session_id: Uuid,
    pub committed_through: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_view: Option<Uuid>,
    pub queued: u32,
    pub parent: Option<TaskActivity>,
    pub children: Vec<TaskActivity>,
    pub reviews: Vec<ReviewSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<QuestionSummary>,
}

impl SessionActivity {
    pub fn active(&self) -> impl Iterator<Item = &TaskActivity> {
        self.parent
            .iter()
            .chain(&self.children)
            .filter(|task| task.receipt.status.is_active())
    }

    pub fn review_for(&self, task: TaskTarget) -> Option<&ReviewSummary> {
        self.reviews
            .iter()
            .find(|review| review.target.task == task)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TaskActivity {
    pub receipt: Receipt,
    pub prompt: String,
    pub phase: TaskPhase,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskPhase {
    #[default]
    Starting,
    Model,
    Tool(String),
    Question,
    Paused,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReviewSummary {
    pub target: ReviewTarget,
    pub tool: String,
    pub subject: String,
}
