use std::sync::Arc;

use alsvith_core::{Event, EventBody};
use alsvith_local::{
    engine::Engine,
    service::SessionService,
    store::{SessionHistory, SessionState},
};
use alsvith_protocol::{SessionActivity, Status};
use anyhow::Result;
use uuid::Uuid;

pub(in crate::tui) struct Observation {
    pub activity: SessionActivity,
    pub events: Result<Vec<Event>>,
    pub state: Option<Result<SessionState>>,
    pub history: Option<Result<SessionHistory>>,
    pub engine: Arc<Engine>,
}

pub(super) struct Follow {
    pub cursor: i64,
    pub conversation_view: Option<Uuid>,
    pub read_events: bool,
    pub check_state: bool,
    pub refresh_state: bool,
    pub prior_status: Option<(Uuid, Status)>,
}

impl Follow {
    pub(super) async fn poll(
        &self,
        engine: Arc<Engine>,
        session: Uuid,
    ) -> Result<Box<Observation>> {
        let service = SessionService::new(engine.store.clone());
        let activity = service.activity(session).await?;
        let switched = activity.conversation_view != self.conversation_view;
        let mut events =
            if !switched && self.read_events && activity.committed_through > self.cursor {
                service.committed_events(session, self.cursor).await
            } else {
                Ok(Vec::new())
            };
        let switched = switched
            || events.as_ref().is_ok_and(|batch| {
                batch
                    .iter()
                    .any(|event| matches!(event.body, EventBody::ConversationRevised { .. }))
            });
        let history = if self.check_state && switched {
            Some(engine.browse_session(session).await)
        } else {
            None
        };
        if switched {
            events = Ok(Vec::new());
        }
        let current = parent_status(&activity);
        let at_head = events.as_ref().is_ok_and(|batch| {
            batch
                .last()
                .and_then(|event| event.sequence)
                .unwrap_or(self.cursor)
                >= activity.committed_through
        });
        let state = if self.check_state
            && !switched
            && at_head
            && current.is_none_or(|(_, status)| status != Status::Running)
            && (self.refresh_state
                || activity.committed_through > self.cursor
                || self.prior_status != current)
        {
            Some(engine.browse_session_state(session).await)
        } else {
            None
        };
        Ok(Box::new(Observation {
            activity,
            events,
            state,
            history,
            engine,
        }))
    }
}

pub(super) fn parent_status(activity: &SessionActivity) -> Option<(Uuid, Status)> {
    activity
        .parent
        .as_ref()
        .map(|task| (task.receipt.request_id, task.receipt.status))
}
