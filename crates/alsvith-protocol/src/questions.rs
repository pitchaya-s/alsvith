use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::TaskTarget;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionTarget {
    pub task: TaskTarget,
    pub id: Uuid,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct QuestionSummary {
    pub target: QuestionTarget,
    pub count: u16,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct QuestionRecord {
    pub target: QuestionTarget,
    pub run_id: Uuid,
    pub sequence: i64,
    pub form: Value,
    pub reply: Option<Value>,
}
