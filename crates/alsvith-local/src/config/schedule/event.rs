use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::automation::EventKind;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EventTrigger {
    pub event: EventKind,
    pub session: Option<Uuid>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_event: bool,
}

impl EventTrigger {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.session.is_none() || self.event != EventKind::SupervisorStarted,
            "a session filter applies to session and turn events"
        );
        Ok(())
    }
}
