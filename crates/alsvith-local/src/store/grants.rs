use alsvith_core::{Event, EventBody, Review};
use alsvith_protocol::{ApprovalGrant, GrantScope, GrantState, RememberApproval};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use super::{PendingReview, SessionOwner, Store, journal::record_event, session_exists};

const SUMMARY: &str = "SELECT g.id, g.session_id, g.request_id, q.profile, json_extract(q.input, '$.agent'),
    g.tool, g.summary, g.request_only, g.expires_at, g.uses,
    CASE WHEN g.revoked_at IS NOT NULL THEN 1 WHEN g.expires_at <= unixepoch() THEN 2
         WHEN g.request_only = 1 AND q.status NOT IN ('queued', 'running', 'interrupted') THEN 3 ELSE 0 END
    FROM approval_grants g JOIN turn_queue q ON q.request_id = g.request_id AND q.session_id = g.session_id";

impl Store {
    pub(crate) async fn approval_grants(&self, session: Uuid) -> Result<Vec<ApprovalGrant>> {
        self.read(move |db| {
            ensure!(
                session_exists(db, session)?,
                "session {session} does not exist"
            );
            let mut query = db.prepare(&format!(
                "{SUMMARY} WHERE g.session_id = ?1 ORDER BY g.rowid DESC"
            ))?;
            query
                .query_map([session.to_string()], summary)?
                .collect::<rusqlite::Result<_>>()
                .map_err(Into::into)
        })
        .await
    }

    pub(crate) async fn revoke_approval_grant(&self, id: Uuid) -> Result<ApprovalGrant> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let changed = tx.execute(
                "UPDATE approval_grants SET revoked_at = coalesce(revoked_at, unixepoch()) WHERE id = ?1",
                [id.to_string()],
            )?;
            ensure!(changed == 1, "unknown approval grant {id}");
            let grant = tx.query_row(&format!("{SUMMARY} WHERE g.id = ?1"), [id.to_string()], summary)?;
            tx.commit()?;
            Ok(grant)
        }).await
    }
}

pub(super) fn record_grant(
    db: &Connection,
    review: &PendingReview,
    decision: RememberApproval,
) -> Result<()> {
    let offered = review
        .review
        .remember
        .as_ref()
        .context("this action can only be approved once")?;
    ensure!(
        (1..=offered.max_seconds).contains(&decision.seconds),
        "this policy can remember the action for 1 to {} seconds",
        offered.max_seconds
    );
    db.execute(
        "INSERT INTO approval_grants (id, session_id, request_id, tool, fingerprint, summary, request_only, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, unixepoch(), unixepoch() + ?8)",
        params![review.review.id.to_string(), review.session_id.to_string(), review.request_id.to_string(),
            review.review.tool, offered.fingerprint, offered.summary, decision.scope == GrantScope::Request, decision.seconds],
    )?;
    Ok(())
}

pub(super) fn same_grant(
    db: &Connection,
    id: Uuid,
    proposed: Option<RememberApproval>,
) -> Result<bool> {
    let prior = db
        .query_row(
            "SELECT request_only, expires_at - created_at FROM approval_grants WHERE id = ?1",
            [id.to_string()],
            |row| {
                Ok(RememberApproval {
                    scope: scope(row.get(0)?),
                    seconds: row.get(1)?,
                })
            },
        )
        .optional()?;
    Ok(prior == proposed)
}

impl SessionOwner<'_> {
    pub(super) async fn commit_saved_approval(
        &self,
        run: Uuid,
        review: &Review,
    ) -> Result<Option<Event>> {
        let Some(offered) = &review.remember else {
            return Ok(None);
        };
        let call_id = review
            .call_id
            .clone()
            .context("saved approvals require a tool call")?;
        let tool = review.tool.clone();
        let fingerprint = offered.fingerprint.clone();
        let id = review.id;
        let session = self.id;
        let lease = self.lease.clone();
        self.store.write(move |db| {
            let _lease = lease;
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let grant: Option<String> = tx.query_row(
                "SELECT g.id FROM approval_grants g
                 JOIN turn_queue origin ON origin.request_id = g.request_id AND origin.session_id = g.session_id
                 JOIN turn_queue active ON active.session_id = g.session_id
                   AND active.status = 'running' AND NOT active.cancel_requested
                 WHERE g.session_id = ?1 AND g.tool = ?2 AND g.fingerprint = ?3
                   AND g.revoked_at IS NULL AND g.expires_at > unixepoch()
                   AND (g.request_only = 0 OR g.request_id = active.request_id)
                   AND origin.profile = active.profile
                   AND json_extract(origin.input, '$.agent') IS json_extract(active.input, '$.agent')
                   AND (SELECT json_extract(e.body, '$.run_id') FROM events e
                        WHERE e.session_id = active.session_id AND e.seq >= active.first_sequence
                        ORDER BY e.seq DESC LIMIT 1) = ?4
                 ORDER BY g.request_only DESC, g.expires_at DESC, g.rowid DESC LIMIT 1",
                params![session.to_string(), &tool, fingerprint, run.to_string()], |row| row.get(0),
            ).optional()?;
            let Some(grant) = grant else { return Ok(None); };
            tx.execute("UPDATE approval_grants SET uses = uses + 1 WHERE id = ?1", [&grant])?;
            let mut event = Event {
                session_id: session, run_id: run, sequence: None,
                body: EventBody::ApprovalReused { id, grant: Uuid::parse_str(&grant)?, call_id, tool },
            };
            event.sequence = Some(record_event(&tx, event.clone())?);
            tx.commit()?;
            Ok(Some(event))
        }).await
    }
}

fn scope(request_only: bool) -> GrantScope {
    if request_only {
        GrantScope::Request
    } else {
        GrantScope::Session
    }
}

fn uuid(row: &Row<'_>, column: usize) -> rusqlite::Result<Uuid> {
    let value: String = row.get(column)?;
    Uuid::parse_str(&value).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(
            column,
            rusqlite::types::Type::Text,
            Box::new(error),
        )
    })
}

fn summary(row: &Row<'_>) -> rusqlite::Result<ApprovalGrant> {
    let state = match row.get::<_, u8>(10)? {
        1 => GrantState::Revoked,
        2 => GrantState::Expired,
        3 => GrantState::RequestSettled,
        _ => GrantState::Active,
    };
    Ok(ApprovalGrant {
        id: uuid(row, 0)?,
        session_id: uuid(row, 1)?,
        request_id: uuid(row, 2)?,
        profile: row.get(3)?,
        agent: row.get(4)?,
        tool: row.get(5)?,
        summary: row.get(6)?,
        scope: scope(row.get(7)?),
        expires_at: row.get(8)?,
        uses: row.get(9)?,
        state,
    })
}
