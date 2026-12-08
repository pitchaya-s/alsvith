mod activity;
mod control;
mod plans;
mod project;
mod questions;

use std::{sync::Arc, time::Duration};

use alsvith_core::{Event, Reviewer};
use alsvith_protocol::{
    ApprovalGrant, Observation, ProposedReview, Receipt, RememberApproval, Review, Watch,
};
use anyhow::{Result, ensure};
use uuid::Uuid;

use crate::store::{EVENT_PAGE_SIZE, EventCursor, JournalReviewer, Store};

pub use control::{ControlResponse, ControlService};

pub struct SessionService {
    store: Store,
}

impl SessionService {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    pub fn reviewer(
        &self,
        session: Uuid,
        registered: impl Fn(ProposedReview) + Send + Sync + 'static,
    ) -> Arc<dyn Reviewer> {
        Arc::new(JournalReviewer::new(
            self.store.clone(),
            session,
            move |review| {
                registered(project::proposal(review));
            },
        ))
    }

    pub async fn list_reviews(&self, session: Uuid) -> Result<Vec<Review>> {
        Ok(self
            .store
            .pending_reviews(session)
            .await?
            .into_iter()
            .map(project::review)
            .collect())
    }

    pub async fn review(&self, id: Uuid) -> Result<Review> {
        Ok(project::review(self.store.pending_review(id).await?))
    }

    pub async fn decide_review(
        &self,
        id: Uuid,
        approved: bool,
        remember: Option<RememberApproval>,
    ) -> Result<Review> {
        Ok(project::review(
            self.store.decide_review(id, approved, remember).await?,
        ))
    }

    pub async fn approval_grants(&self, session: Uuid) -> Result<Vec<ApprovalGrant>> {
        self.store.approval_grants(session).await
    }

    pub async fn revoke_approval_grant(&self, id: Uuid) -> Result<ApprovalGrant> {
        self.store.revoke_approval_grant(id).await
    }

    pub async fn status(&self, request: Uuid) -> Result<Receipt> {
        Ok(project::receipt(self.store.request(request).await?))
    }

    pub async fn cancel(&self, request: Uuid) -> Result<Receipt> {
        Ok(project::receipt(self.store.cancel_request(request).await?))
    }

    pub async fn export(
        &self,
        session: Uuid,
        after: i64,
        limit: Option<u32>,
        include_content: bool,
        mut visit: impl FnMut(Observation) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        self.store
            .visit_events(session, after, limit, move |event| {
                visit(project::observation(event, include_content)?)
            })
            .await
    }

    pub async fn watch(&self, watch: Watch) -> Result<Observations> {
        let poll_ms = watch.poll_ms.unwrap_or(100);
        ensure!(
            (25..=2000).contains(&poll_ms),
            "poll_ms must be from 25 to 2000"
        );
        let cursor = EventCursor::open(
            self.store.clone(),
            watch.session,
            watch.after,
            watch.until_run,
            Duration::from_millis(poll_ms),
        )
        .await?;
        Ok(Observations {
            cursor,
            include_content: watch.include_content,
        })
    }

    /// Returns one page of committed events after the caller's exclusive cursor.
    pub async fn committed_events(&self, session: Uuid, after: i64) -> Result<Vec<Event>> {
        self.store.event_page(session, after, EVENT_PAGE_SIZE).await
    }
}

pub struct Observations {
    cursor: EventCursor,
    include_content: bool,
}

impl Observations {
    pub async fn next(&mut self) -> Result<Option<Observation>> {
        self.cursor
            .next()
            .await?
            .map(|event| project::observation(event, self.include_content))
            .transpose()
    }
}
pub use activity::{TaskDetail, WorkspaceTask};
pub use project::observation as project_observation;
