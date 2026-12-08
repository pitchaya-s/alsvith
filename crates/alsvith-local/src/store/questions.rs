use std::time::Duration;

use alsvith_core::{
    Event, EventBody,
    question::{QuestionReply, QuestionRequest},
};
use alsvith_protocol::{QuestionSummary, QuestionTarget, TaskTarget};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    ActivityScope, Store,
    journal::record_event,
    operator::{Interaction, current_event},
    session_exists,
};

const ACTIVE: &str = "FROM waiting_questions w
    JOIN turn_queue q ON q.request_id = w.request_id AND q.session_id = w.session_id
    JOIN events e ON e.session_id = w.session_id AND e.seq = w.sequence
    LEFT JOIN events r ON r.session_id = w.session_id AND r.seq = w.reply_sequence
    WHERE q.status = 'running' AND q.cancel_requested = 0 AND w.sequence >= q.first_sequence";
const FIELDS: &str = "w.id, w.request_id, w.sequence, e.body, r.body";

pub(crate) struct PendingQuestion {
    pub target: QuestionTarget,
    pub run: Uuid,
    pub sequence: i64,
    pub question: QuestionRequest,
    pub reply: Option<QuestionReply>,
}

impl Store {
    pub(super) async fn request_question(
        &self,
        session: Uuid,
        proposed: QuestionRequest,
    ) -> Result<Option<Event>> {
        let id = proposed.id;
        let _lease = self.own_interaction(Interaction::Question, id)?;
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let (request, sequence, event) = current_event(&tx, session)?;
            ensure!(matches!(event.body, EventBody::QuestionAsked { question } if *question == proposed),
                "the question does not match the current journal entry");
            tx.execute(
                "INSERT INTO waiting_questions (id, session_id, sequence, request_id) VALUES (?1, ?2, ?3, ?4)",
                params![id.to_string(), session.to_string(), sequence, request],
            )?;
            tx.commit()?;
            Ok(())
        }).await?;
        loop {
            let response = self
                .read(move |db| {
                    Ok(db
                        .query_row(
                            "SELECT r.body FROM waiting_questions w LEFT JOIN events r
                   ON r.session_id = w.session_id AND r.seq = w.reply_sequence
                 WHERE w.id = ?1 AND w.session_id = ?2",
                            params![id.to_string(), session.to_string()],
                            |row| row.get::<_, Option<String>>(0),
                        )
                        .optional()?)
                })
                .await?;
            match response {
                Some(Some(event)) => {
                    return serde_json::from_str(&event)
                        .map(Some)
                        .context("read the committed operator reply");
                }
                Some(None) => tokio::time::sleep(Duration::from_millis(75)).await,
                None => return Ok(None),
            }
        }
    }

    pub(crate) async fn pending_questions(&self, parent: Uuid) -> Result<Vec<PendingQuestion>> {
        let store = self.clone();
        self.read(move |db| {
            ensure!(
                session_exists(db, parent)?,
                "session {parent} does not exist"
            );
            let mut statement = db.prepare(&format!(
                "SELECT {FIELDS} {ACTIVE}
                AND w.reply_sequence IS NULL
                AND (w.session_id = ?1 OR json_extract(q.input, '$.delegation.parent_session') = ?1)
                ORDER BY w.session_id, w.sequence"
            ))?;
            let rows = statement.query_map([parent.to_string()], QuestionRow::read)?;
            let mut pending = Vec::new();
            for row in rows {
                let question = row?.parse()?;
                let scope = ActivityScope {
                    parent,
                    task: question.target.task,
                };
                scope.validate(db)?;
                if question.has_owner(&store)? {
                    pending.push(question);
                }
            }
            Ok(pending)
        })
        .await
    }

    pub(crate) async fn pending_question(
        &self,
        id: Uuid,
        scope: Option<ActivityScope>,
    ) -> Result<PendingQuestion> {
        let store = self.clone();
        self.read(move |db| active_question(&store, db, id, scope))
            .await
    }

    pub(crate) async fn answer_question(
        &self,
        id: Uuid,
        scope: Option<ActivityScope>,
        reply: QuestionReply,
    ) -> Result<PendingQuestion> {
        let store = self.clone();
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut pending = active_question(&store, &tx, id, scope)?;
            pending.question.form.validate_reply(&reply)?;
            if let Some(prior) = &pending.reply {
                ensure!(prior == &reply, "this question already has a reply");
            } else {
                let sequence = record_event(
                    &tx,
                    Event {
                        session_id: pending.target.task.session_id,
                        run_id: pending.run,
                        sequence: None,
                        body: EventBody::QuestionReplied {
                            id,
                            reply: reply.clone(),
                        },
                    },
                )?;
                tx.execute(
                    "UPDATE waiting_questions SET reply_sequence = ?2 WHERE id = ?1",
                    params![id.to_string(), sequence],
                )?;
                pending.reply = Some(reply);
            }
            tx.commit()?;
            Ok(pending)
        })
        .await
    }

    pub(super) fn discard_question_registrations(
        &self,
        db: &Connection,
        request: Uuid,
    ) -> Result<()> {
        let mut statement =
            db.prepare("DELETE FROM waiting_questions WHERE request_id = ?1 RETURNING id")?;
        for id in statement.query_map([request.to_string()], |row| row.get::<_, String>(0))? {
            if let Ok(id) = Uuid::parse_str(&id?) {
                self.release_interaction(Interaction::Question, id);
            }
        }
        Ok(())
    }
}

pub(super) fn question_summaries(
    store: &Store,
    db: &Connection,
    task: TaskTarget,
) -> Result<Vec<QuestionSummary>> {
    let mut statement = db.prepare(&format!(
        "SELECT w.id, json_array_length(e.body, '$.question.form.questions')
        {ACTIVE} AND w.session_id = ?1 AND w.request_id = ?2 AND w.reply_sequence IS NULL
        ORDER BY w.sequence"
    ))?;
    let rows = statement.query_map(
        params![task.session_id.to_string(), task.request_id.to_string()],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, u16>(1)?)),
    )?;
    let mut pending = Vec::new();
    for row in rows {
        let (id, count) = row?;
        let id = Uuid::parse_str(&id)?;
        if store.interaction_has_owner(Interaction::Question, id)?
            && store.try_lock_session(task.session_id)?.is_none()
        {
            pending.push(QuestionSummary {
                target: QuestionTarget { task, id },
                count,
            });
        }
    }
    Ok(pending)
}

fn active_question(
    store: &Store,
    db: &Connection,
    id: Uuid,
    scope: Option<ActivityScope>,
) -> Result<PendingQuestion> {
    if let Some(scope) = scope {
        scope.validate(db)?;
    }
    let question = db
        .query_row(
            &format!("SELECT {FIELDS} {ACTIVE} AND w.id = ?1"),
            [id.to_string()],
            QuestionRow::read,
        )
        .optional()?
        .with_context(|| format!("question {id} is no longer waiting"))?
        .parse()?;
    ensure!(
        scope.is_none_or(|scope| scope.task == question.target.task),
        "question belongs to another request"
    );
    ensure!(
        question.has_owner(store)?,
        "the execution owner for question {id} has exited"
    );
    Ok(question)
}

impl PendingQuestion {
    fn has_owner(&self, store: &Store) -> Result<bool> {
        Ok(
            store.interaction_has_owner(Interaction::Question, self.target.id)?
                && store
                    .try_lock_session(self.target.task.session_id)?
                    .is_none(),
        )
    }
}

struct QuestionRow {
    id: String,
    request: String,
    sequence: i64,
    asked: String,
    answer: Option<String>,
}

impl QuestionRow {
    fn read(row: &Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            id: row.get(0)?,
            request: row.get(1)?,
            sequence: row.get(2)?,
            asked: row.get(3)?,
            answer: row.get(4)?,
        })
    }

    fn parse(self) -> Result<PendingQuestion> {
        let id = Uuid::parse_str(&self.id)?;
        let event: Event = serde_json::from_str(&self.asked)?;
        let EventBody::QuestionAsked { question } = event.body else {
            anyhow::bail!("question registration points to a different event type");
        };
        ensure!(
            question.id == id && event.sequence == Some(self.sequence),
            "question registration does not match the journaled request"
        );
        let reply = if let Some(answer) = self.answer {
            let answer: Event = serde_json::from_str(&answer)?;
            let EventBody::QuestionReplied {
                id: answered,
                reply,
            } = answer.body
            else {
                anyhow::bail!("question response points to a different event type");
            };
            ensure!(
                answered == id
                    && answer.session_id == event.session_id
                    && answer.run_id == event.run_id,
                "answer belongs to another question"
            );
            Some(reply)
        } else {
            None
        };
        Ok(PendingQuestion {
            target: QuestionTarget {
                id,
                task: TaskTarget {
                    session_id: event.session_id,
                    request_id: Uuid::parse_str(&self.request)?,
                },
            },
            run: event.run_id,
            sequence: self.sequence,
            question: *question,
            reply,
        })
    }
}
