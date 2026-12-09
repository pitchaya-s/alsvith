use alsvith_core::question::QuestionRequest;
use alsvith_core::{AnswerCommit, Event, EventBody, Journal, Review, Status};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use uuid::Uuid;

use crate::automation::EventKind;

use super::{SessionOwner, Store, automation, queue::steering};

impl Store {
    pub async fn acknowledge(&self, session: Uuid, effect: Uuid) -> Result<()> {
        let owner = self.acquire_session(session)?;
        owner
            .append(&Event {
                session_id: session,
                run_id: Uuid::new_v4(),
                sequence: None,
                body: EventBody::EffectAcknowledged {
                    id: effect,
                    restored: false,
                },
            })
            .await?;
        Ok(())
    }
}

#[async_trait]
impl Journal for SessionOwner<'_> {
    async fn reuse_approval(&self, run: Uuid, review: &Review) -> Result<Option<Event>> {
        self.commit_saved_approval(run, review).await
    }

    async fn append(&self, event: &Event) -> Result<i64> {
        let [sequence] = self.append_events([event.clone()]).await?;
        Ok(sequence)
    }

    async fn append_reply_and(&self, reply: &Event, next: &Event) -> Result<[i64; 2]> {
        ensure!(
            matches!(&reply.body, EventBody::ModelFinished { response, .. } if response.calls.is_empty())
                && matches!(
                    next.body,
                    EventBody::UserSteering { check: Some(_), .. } | EventBody::RunFinished { .. }
                )
                && reply.run_id == next.run_id,
            "a closing reply requires the check result or the outcome that follows it"
        );
        self.append_events([reply.clone(), next.clone()]).await
    }

    async fn append_run_start(&self, start: &Event, input: &Event) -> Result<[i64; 2]> {
        ensure!(
            matches!(start.body, EventBody::RunStarted { .. })
                && matches!(input.body, EventBody::UserMessage { .. })
                && start.run_id == input.run_id,
            "a run start requires the matching user message"
        );
        self.append_events([start.clone(), input.clone()]).await
    }

    async fn append_recovery(&self, events: &[Event]) -> Result<Vec<i64>> {
        let (marker, receipts) = events
            .split_last()
            .ok_or_else(|| anyhow::anyhow!("recovery requires a boundary marker"))?;
        ensure!(
            marker.session_id == self.id
                && matches!(marker.body, EventBody::RunRecovered { .. })
                && receipts.iter().all(|event| event.session_id == self.id
                    && event.run_id == marker.run_id
                    && matches!(
                        event.body,
                        EventBody::ApprovalResolved {
                            approved: false,
                            ..
                        } | EventBody::ToolFinished { .. }
                    )),
            "invalid recovery boundary"
        );
        let lease = self.lease.clone();
        let events = events.to_vec();
        self.store
            .write(move |database| {
                let _lease = lease;
                let tx = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let sequences = events
                    .into_iter()
                    .map(|event| record_event(&tx, event))
                    .collect::<Result<_>>()?;
                tx.commit()?;
                Ok(sequences)
            })
            .await
    }

    async fn append_answer(
        &self,
        reply: &Event,
        end: &Event,
        allow_steering: bool,
    ) -> Result<AnswerCommit> {
        ensure!(
            reply.session_id == self.id
                && end.session_id == self.id
                && reply.run_id == end.run_id
                && matches!(&reply.body, EventBody::ModelFinished { response, .. } if response.calls.is_empty())
                && matches!(&end.body, EventBody::RunFinished { outcome, .. } if outcome == "completed"),
            "a final answer requires a reply and completed outcome from this run"
        );
        let lease = self.lease.clone();
        let (reply, end) = (reply.clone(), end.clone());
        self.store
            .write(move |database| {
                let _lease = lease;
                let tx = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let (session, run) = (reply.session_id, reply.run_id);
                let has_text = matches!(&reply.body, EventBody::ModelFinished { response, .. } if !response.text.trim().is_empty());
                let reply_sequence = record_event(&tx, reply)?;
                // Steering admission takes the same write lock as finalization.
                // A correction is applied in this transaction or stays queued.
                let messages = if allow_steering {
                    steering::record_pending(&tx, session, run)?
                } else {
                    Vec::new()
                };
                let result = if messages.is_empty() {
                    let end_sequence = record_event(&tx, end)?;
                    if has_text {
                        super::plans::record_draft(&tx, session, run, reply_sequence)?;
                    }
                    AnswerCommit::Completed([reply_sequence, end_sequence])
                } else {
                    AnswerCommit::Steered {
                        reply_sequence,
                        messages,
                    }
                };
                tx.commit()?;
                Ok(result)
            })
            .await
    }

    async fn steering_pending(&self, run: Uuid) -> Result<bool> {
        self.has_steering(run).await
    }

    async fn take_steering(&self, run: Uuid) -> Result<Vec<Event>> {
        self.apply_steering(run).await
    }

    async fn pause_requested(&self) -> Result<bool> {
        self.hold_requested().await
    }

    async fn await_question(&self, request: &QuestionRequest) -> Result<Option<Event>> {
        self.store.request_question(self.id, request.clone()).await
    }
}

impl SessionOwner<'_> {
    async fn append_events<const N: usize>(&self, events: [Event; N]) -> Result<[i64; N]> {
        ensure!(
            events.iter().all(|event| event.session_id == self.id),
            "event belongs to another session"
        );
        let lease = self.lease.clone();
        self.store
            .write(move |database| {
                let _lease = lease;
                let transaction =
                    database.transaction_with_behavior(TransactionBehavior::Immediate)?;
                let mut sequences = [0; N];
                for (event, sequence) in events.into_iter().zip(&mut sequences) {
                    *sequence = record_event(&transaction, event)?;
                }
                transaction.commit()?;
                Ok(sequences)
            })
            .await
    }
}

pub(super) fn record_event(transaction: &Transaction<'_>, mut event: Event) -> Result<i64> {
    let key = event.session_id.to_string();
    let sequence: i64 = transaction.query_row(
        "SELECT coalesce(max(seq), 0) + 1 FROM events WHERE session_id = ?1",
        [&key],
        |row| row.get(0),
    )?;
    event.sequence = Some(sequence);
    match &event.body {
        EventBody::ToolStarted {
            id,
            name,
            plan,
            recovery_hint,
            ..
        } if plan.effect.requires_reconciliation() => {
            let mut description = format!("{name} · {}", plan.target);
            if let Some(hint) = recovery_hint {
                description.push('\n');
                description.push_str(hint);
            }
            transaction.execute(
                "INSERT INTO pending_effects (session_id, id, description) VALUES (?1, ?2, ?3)",
                params![&key, id.to_string(), description],
            )?;
        }
        EventBody::ToolFinished {
            id: Some(id),
            result,
        } if result.status == Status::Uncertain => {
            super::edits::invalidate_after_workspace_edit(transaction, &key, &id.to_string())?;
            transaction.execute(
                "INSERT INTO pending_effects (session_id, id, description) VALUES (?1, ?2, ?3)
                 ON CONFLICT (session_id, id) DO NOTHING",
                params![&key, id.to_string(), &result.name],
            )?;
        }
        EventBody::ToolFinished {
            id: Some(id),
            result,
        } => {
            if result.status == Status::Completed {
                super::edits::invalidate_after_workspace_edit(transaction, &key, &id.to_string())?;
            }
            transaction.execute(
                "DELETE FROM pending_effects WHERE session_id = ?1 AND id = ?2",
                params![&key, id.to_string()],
            )?;
            super::edits::settle_edit(transaction, &key, &id.to_string(), result.status)?;
        }
        EventBody::ApprovalResolved { id, .. } => {
            transaction.execute(
                "DELETE FROM waiting_reviews WHERE id = ?1 AND session_id = ?2",
                params![id.to_string(), &key],
            )?;
        }
        EventBody::EffectAcknowledged { id, .. }
        | EventBody::WorkspaceRewound { id, .. }
        | EventBody::WorkspaceRedone { id, .. } => {
            if let EventBody::EffectAcknowledged { restored, .. } = event.body {
                super::edits::invalidate_abandoned_rewind(
                    transaction,
                    &key,
                    &id.to_string(),
                    restored,
                )?;
            }
            if transaction.execute(
                "DELETE FROM pending_effects WHERE session_id = ?1 AND id = ?2",
                params![&key, id.to_string()],
            )? != 1
            {
                bail!(
                    "pending effect {id} does not exist in session {}",
                    event.session_id
                );
            }
            if matches!(event.body, EventBody::EffectAcknowledged { .. }) {
                super::edits::acknowledge_edit(transaction, &key, &id.to_string())?;
            }
        }
        _ => {}
    }
    write_event(transaction, &key, &event)?;
    if matches!(event.body, EventBody::RunStarted { .. }) {
        automation::record_session_event(
            transaction,
            EventKind::TurnStarted,
            event.session_id,
            event.run_id,
            Some(sequence),
        )?;
    }
    transaction.execute(
        "UPDATE sessions SET updated_at = CURRENT_TIMESTAMP WHERE id = ?1",
        [&key],
    )?;
    Ok(sequence)
}

/// Stores an event and its search entry. Live effects are projected by `record_event`.
pub(super) fn write_event(database: &Connection, session: &str, event: &Event) -> Result<()> {
    let sequence = event.sequence.context("event is missing its sequence")?;
    match &event.body {
        EventBody::UserMessage { text, .. } | EventBody::UserSteering { text, .. } => {
            index(database, session, sequence, text)?;
        }
        EventBody::ModelFinished { response, .. } if !response.text.is_empty() => {
            index(database, session, sequence, &response.text)?;
        }
        _ => {}
    }
    database.execute(
        "INSERT INTO events (session_id, seq, body) VALUES (?1, ?2, ?3)",
        params![session, sequence, serde_json::to_string(event)?],
    )?;
    Ok(())
}

fn index(database: &Connection, session: &str, sequence: i64, text: &str) -> Result<()> {
    database.execute(
        "INSERT INTO session_search (session_id, sequence, text) VALUES (?1, ?2, ?3)",
        params![session, sequence, text],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;

    #[tokio::test]
    async fn a_failed_run_outcome_rolls_back_its_answer_and_search_entry() -> Result<()> {
        let directory = tempdir()?;
        let store = Store::open(&directory.path().join("data"))?;
        let session = Uuid::new_v4();
        let owner = store.acquire_session(session)?;
        owner
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;
        store
            .write(|database| {
                database.execute_batch(
                    "CREATE TEMP TRIGGER reject_outcome BEFORE INSERT ON events
                 WHEN json_extract(NEW.body, '$.event') = 'run_finished'
                 BEGIN SELECT RAISE(ABORT, 'fixture rejected outcome'); END;",
                )?;
                Ok(())
            })
            .await?;

        let reply = Event {
            session_id: session,
            run_id: Uuid::new_v4(),
            sequence: None,
            body: EventBody::ModelFinished {
                response: alsvith_core::Completion {
                    text: "Atomic settlement".into(),
                    ..Default::default()
                },
                reasoning_summary: String::new(),
            },
        };
        let end = Event {
            body: EventBody::RunFinished {
                outcome: "completed".into(),
                detail: None,
                structured_output: Some(serde_json::Value::Null),
            },
            ..reply.clone()
        };
        assert!(owner.append_answer(&reply, &end, true).await.is_err());
        assert!(store.events(session).await?.is_empty());
        assert!(store.search("settlement").await?.is_empty());

        store
            .write(|database| {
                database.execute_batch("DROP TRIGGER reject_outcome")?;
                Ok(())
            })
            .await?;
        assert!(matches!(
            owner.append_answer(&reply, &end, true).await?,
            AnswerCommit::Completed([1, 2])
        ));
        let events = store.events(session).await?;
        assert!(matches!(
            events.last().map(|event| &event.body),
            Some(EventBody::RunFinished {
                structured_output: Some(serde_json::Value::Null),
                ..
            })
        ));
        assert_eq!(store.search("settlement").await?[0].session_id, session);
        Ok(())
    }

    #[tokio::test]
    async fn a_failed_user_message_rolls_back_the_run_start_and_search_entry() -> Result<()> {
        let directory = tempdir()?;
        let store = Store::open(&directory.path().join("data"))?;
        let session = Uuid::new_v4();
        let owner = store.acquire_session(session)?;
        owner
            .open(false, "scope".into(), "fixture".into(), None)
            .await?;
        store
            .write(|database| {
                database.execute_batch(
                    "CREATE TEMP TRIGGER reject_input BEFORE INSERT ON events
                 WHEN json_extract(NEW.body, '$.event') = 'user_message'
                 BEGIN SELECT RAISE(ABORT, 'fixture rejected input'); END;",
                )?;
                Ok(())
            })
            .await?;

        let start = Event {
            session_id: session,
            run_id: Uuid::new_v4(),
            sequence: None,
            body: EventBody::RunStarted {
                model: "fixture".into(),
                planning: false,
                recovery: None,
            },
        };
        let input = Event {
            body: EventBody::UserMessage {
                text: "Atomic admission".into(),
                images: Vec::new(),
            },
            ..start.clone()
        };
        assert!(owner.append_run_start(&start, &input).await.is_err());
        assert!(store.events(session).await?.is_empty());
        assert!(store.search("admission").await?.is_empty());

        store
            .write(|database| {
                database.execute_batch("DROP TRIGGER reject_input")?;
                Ok(())
            })
            .await?;
        assert_eq!(owner.append_run_start(&start, &input).await?, [1, 2]);
        assert_eq!(store.events(session).await?.len(), 2);
        assert_eq!(store.search("admission").await?[0].session_id, session);
        Ok(())
    }
}
