use std::time::Duration;

use anyhow::{Result, bail, ensure};
use tokio::time::sleep;
use uuid::Uuid;

use crate::{Event, EventBody};

use super::{Run, context::turn::TurnContext, repetition::RepetitionGuard};

impl Run<'_> {
    pub(super) async fn wait_for_correction(&self, run: Uuid) -> Result<()> {
        while !self.journal.steering_pending(run).await? {
            sleep(Duration::from_millis(100)).await;
        }
        Ok(())
    }

    pub(super) async fn steering(&self, run_id: Uuid) -> Result<Vec<Event>> {
        if self.journal.steering_pending(run_id).await? {
            self.journal.take_steering(run_id).await
        } else {
            Ok(Vec::new())
        }
    }

    pub(super) fn apply_steering(
        &self,
        run_id: Uuid,
        events: Vec<Event>,
        history: &mut TurnContext<'_>,
        tools: &mut RepetitionGuard,
    ) -> Result<()> {
        for event in events {
            ensure!(
                event.session_id == self.session_id
                    && event.run_id == run_id
                    && event.sequence.is_some(),
                "steering journal returned an invalid event"
            );
            let EventBody::UserSteering { text, .. } = &event.body else {
                bail!("steering journal returned a different event kind");
            };
            history.record_steering(text.clone());
            tools.clear();
            (self.emit)(event);
        }
        Ok(())
    }
}
