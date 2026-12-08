use std::time::Duration;

use alsvith_core::{Decision, Event, EventBody, Review, Reviewer};
use alsvith_protocol::{RememberApproval, ReviewSummary, ReviewTarget, TaskTarget};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    ActivityScope, Store,
    grants::{record_grant, same_grant},
    operator::{Interaction, current_event},
    session_exists,
};

const ACTIVE: &str = "FROM waiting_reviews w
    JOIN turn_queue q ON q.request_id = w.request_id AND q.session_id = w.session_id
    JOIN events e ON e.session_id = w.session_id AND e.seq = w.sequence
    WHERE q.status = 'running' AND q.cancel_requested = 0
          AND w.sequence >= q.first_sequence";
const REVIEW_FIELDS: &str = "w.request_id, w.sequence, w.approved, e.body";

pub(crate) struct PendingReview {
    pub session_id: Uuid,
    pub run_id: Uuid,
    pub request_id: Uuid,
    pub sequence: i64,
    pub review: Review,
    pub approved: Option<bool>,
}

pub(crate) struct JournalReviewer {
    store: Store,
    session: Uuid,
    registered: Box<dyn Fn(Review) + Send + Sync>,
}

impl JournalReviewer {
    pub(crate) fn new(
        store: Store,
        session: Uuid,
        registered: impl Fn(Review) + Send + Sync + 'static,
    ) -> Self {
        Self {
            store,
            session,
            registered: Box::new(registered),
        }
    }
}

#[async_trait]
impl Reviewer for JournalReviewer {
    async fn review(&self, proposed: Review) -> Decision {
        self.store
            .request_review(self.session, proposed, &self.registered)
            .await
            .unwrap_or(Decision::Unavailable)
    }

    fn accepts_questions(&self) -> bool {
        true
    }
}

impl Store {
    pub async fn request_review(
        &self,
        session: Uuid,
        proposed: Review,
        waiting: impl FnOnce(Review) + Send,
    ) -> Result<Decision> {
        let id = proposed.id;
        let _lease = self.own_interaction(Interaction::Review, id)?;
        waiting(self.begin_review(session, proposed).await?);
        self.await_review(session, id).await
    }

    /// Wait for a decision on a registered review.
    async fn await_review(&self, session: Uuid, id: Uuid) -> Result<Decision> {
        loop {
            let record = self
                .read(move |db| {
                    Ok(db.query_row(
                        "SELECT approved FROM waiting_reviews WHERE id = ?1 AND session_id = ?2",
                        params![id.to_string(), session.to_string()],
                        |row| row.get::<_, Option<bool>>(0),
                    ).optional()?)
                })
                .await?;
            match record {
                Some(Some(true)) => return Ok(Decision::Approve),
                Some(Some(false)) => return Ok(Decision::Decline),
                None => return Ok(Decision::Unavailable),
                Some(None) => tokio::time::sleep(Duration::from_millis(75)).await,
            }
        }
    }

    /// Make the active journaled review available to another local client.
    async fn begin_review(&self, session: Uuid, proposed: Review) -> Result<Review> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (request, sequence, event) = current_event(&tx, session)?;
            let EventBody::ApprovalRequired { review } = event.body else {
                bail!("the review is no longer the current journal entry");
            };
            ensure!(
                review == proposed,
                "the review does not match the journaled action"
            );
            tx.execute(
                "INSERT INTO waiting_reviews (id, session_id, sequence, request_id)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    review.id.to_string(),
                    session.to_string(),
                    sequence,
                    request
                ],
            )?;
            tx.commit()?;
            Ok(proposed)
        })
        .await
    }

    pub(crate) async fn pending_reviews(&self, session: Uuid) -> Result<Vec<PendingReview>> {
        let store = self.clone();
        self.read(move |db| {
            ensure!(
                session_exists(db, session)?,
                "session {session} does not exist"
            );
            if store.try_lock_session(session)?.is_some() {
                return Ok(Vec::new());
            }
            let mut query = db.prepare(&format!(
                "SELECT {REVIEW_FIELDS} {ACTIVE} AND w.session_id = ?1 ORDER BY w.sequence"
            ))?;
            let records = query.query_map([session.to_string()], record_from_row)?;
            let mut reviews = Vec::new();
            for record in records {
                let review = record?.parse()?;
                if store.interaction_has_owner(Interaction::Review, review.review.id)? {
                    reviews.push(review);
                }
            }
            Ok(reviews)
        })
        .await
    }

    pub(crate) async fn pending_review(&self, id: Uuid) -> Result<PendingReview> {
        let store = self.clone();
        self.read(move |db| active_review(&store, db, id, None))
            .await
    }

    pub(crate) async fn activity_review(
        &self,
        scope: ActivityScope,
        id: Uuid,
    ) -> Result<PendingReview> {
        let store = self.clone();
        self.read(move |db| {
            let review = active_review(&store, db, id, Some(scope))?;
            ensure!(
                review.approved.is_none(),
                "this review already has a decision"
            );
            Ok(review)
        })
        .await
    }

    pub(super) fn discard_review_registrations(
        &self,
        db: &Connection,
        request: Uuid,
    ) -> Result<()> {
        let mut delete =
            db.prepare("DELETE FROM waiting_reviews WHERE request_id = ?1 RETURNING id")?;
        let discarded = delete.query_map([request.to_string()], |row| row.get::<_, String>(0))?;
        for id in discarded {
            if let Ok(id) = Uuid::parse_str(&id?) {
                self.release_interaction(Interaction::Review, id);
            }
        }
        Ok(())
    }

    pub(crate) async fn decide_review(
        &self,
        id: Uuid,
        approved: bool,
        remember: Option<RememberApproval>,
    ) -> Result<PendingReview> {
        self.set_review_decision(id, approved, remember, None).await
    }

    pub(crate) async fn decide_activity_review(
        &self,
        scope: ActivityScope,
        id: Uuid,
        approved: bool,
        remember: Option<RememberApproval>,
    ) -> Result<PendingReview> {
        self.set_review_decision(id, approved, remember, Some(scope))
            .await
    }

    async fn set_review_decision(
        &self,
        id: Uuid,
        approved: bool,
        remember: Option<RememberApproval>,
        scope: Option<ActivityScope>,
    ) -> Result<PendingReview> {
        ensure!(
            approved || remember.is_none(),
            "only approvals can be remembered"
        );
        let store = self.clone();
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut review = active_review(&store, &tx, id, scope)?;
            match review.approved {
                Some(prior) => ensure!(
                    prior == approved && same_grant(&tx, id, remember)?,
                    "this review already has a decision"
                ),
                None => {
                    if let Some(remember) = remember {
                        record_grant(&tx, &review, remember)?;
                    }
                    tx.execute(
                        "UPDATE waiting_reviews SET approved = ?2 WHERE id = ?1",
                        params![id.to_string(), approved],
                    )?;
                    review.approved = Some(approved);
                }
            }
            tx.commit()?;
            Ok(review)
        })
        .await
    }
}

fn active_review(
    store: &Store,
    db: &Connection,
    id: Uuid,
    scope: Option<ActivityScope>,
) -> Result<PendingReview> {
    if let Some(scope) = scope {
        scope.validate(db)?;
    }
    let record = db
        .query_row(
            &format!(
                "SELECT {REVIEW_FIELDS} {ACTIVE} AND w.id = ?1
                      AND (?2 IS NULL OR (w.session_id = ?2 AND w.request_id = ?3))"
            ),
            params![
                id.to_string(),
                scope.map(|scope| scope.task.session_id.to_string()),
                scope.map(|scope| scope.task.request_id.to_string())
            ],
            record_from_row,
        )
        .optional()?
        .with_context(|| format!("review {id} is not waiting for a decision"))?;
    let review = record.parse()?;
    ensure!(
        id == review.review.id
            && scope.is_none_or(|scope| scope.task.session_id == review.session_id),
        "review registration does not match the journaled action"
    );
    ensure!(
        store.try_lock_session(review.session_id)?.is_none()
            && store.interaction_has_owner(Interaction::Review, id)?,
        "the execution owner for review {id} has exited"
    );
    Ok(review)
}

pub(super) fn review_summaries(
    store: &Store,
    db: &Connection,
    session: Uuid,
    request: Uuid,
) -> Result<Vec<ReviewSummary>> {
    if store.try_lock_session(session)?.is_some() {
        return Ok(Vec::new());
    }
    let mut query = db.prepare(&format!(
        "SELECT w.id, substr(json_extract(e.body, '$.review.tool'), 1, 160),
                substr(json_extract(e.body, '$.review.plan.target'), 1, 160)
         {ACTIVE} AND w.session_id = ?1 AND w.request_id = ?2 AND w.approved IS NULL
         ORDER BY w.sequence"
    ))?;
    let rows = query.query_map(params![session.to_string(), request.to_string()], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut summaries = Vec::new();
    for row in rows {
        let (id, tool, subject) = row?;
        let id = Uuid::parse_str(&id)?;
        if store.interaction_has_owner(Interaction::Review, id)? {
            summaries.push(ReviewSummary {
                target: ReviewTarget {
                    task: TaskTarget {
                        session_id: session,
                        request_id: request,
                    },
                    id,
                },
                tool,
                subject,
            });
        }
    }
    Ok(summaries)
}

struct Record {
    request: String,
    sequence: i64,
    approved: Option<bool>,
    event: String,
}

fn record_from_row(row: &Row<'_>) -> rusqlite::Result<Record> {
    Ok(Record {
        request: row.get(0)?,
        sequence: row.get(1)?,
        approved: row.get(2)?,
        event: row.get(3)?,
    })
}

impl Record {
    fn parse(self) -> Result<PendingReview> {
        let event: Event = serde_json::from_str(&self.event)?;
        let EventBody::ApprovalRequired { review } = event.body else {
            bail!("review registration points to a different event type");
        };
        Ok(PendingReview {
            session_id: event.session_id,
            run_id: event.run_id,
            request_id: Uuid::parse_str(&self.request)?,
            sequence: self.sequence,
            review,
            approved: self.approved,
        })
    }
}
