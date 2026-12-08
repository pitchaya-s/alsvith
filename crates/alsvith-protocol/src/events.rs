use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub session: Uuid,
    #[serde(default)]
    pub after: i64,
    pub until_run: Option<Uuid>,
    #[serde(default)]
    pub include_content: bool,
    #[serde(default)]
    pub poll_ms: Option<u64>,
}

#[derive(Deserialize, Serialize)]
pub struct Observation {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub sequence: i64,
    pub event: String,
    #[serde(flatten)]
    pub content: Map<String, Value>,
}
