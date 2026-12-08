use std::{collections::VecDeque, time::Duration};

use alsvith_core::{Event, EventBody};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use uuid::Uuid;

use crate::store::Store;

pub(crate) const PAGE_SIZE: u32 = 16;

pub(crate) struct EventCursor {
    store: Store,
    session: Uuid,
    sequence: i64,
    until: Option<Uuid>,
    idle_wait: Duration,
    buffer: VecDeque<Event>,
    finished: bool,
}

impl EventCursor {
    pub(crate) async fn open(
        store: Store,
        session: Uuid,
        sequence: i64,
        until: Option<Uuid>,
        idle_wait: Duration,
    ) -> Result<Self> {
        ensure!(sequence >= 0, "event cursor must be nonnegative");
        let finished = if let Some(run) = until.filter(|_| sequence > 0) {
            store
                .read(move |db| {
                    Ok(db.query_row(
                        "SELECT EXISTS (SELECT 1 FROM events WHERE session_id = ?1 AND seq <= ?2
                           AND json_extract(body, '$.run_id') = ?3
                           AND json_extract(body, '$.event') = 'run_finished')",
                        params![session.to_string(), sequence, run.to_string()],
                        |row| row.get(0),
                    )?)
                })
                .await?
        } else {
            false
        };
        Ok(Self {
            store,
            session,
            sequence,
            until,
            idle_wait,
            buffer: VecDeque::new(),
            finished,
        })
    }

    pub(crate) async fn next(&mut self) -> Result<Option<Event>> {
        if self.finished {
            return Ok(None);
        }
        loop {
            if let Some(event) = self.buffer.pop_front() {
                self.sequence = event
                    .sequence
                    .context("committed event is missing its sequence")?;
                self.finished = self.until == Some(event.run_id)
                    && matches!(event.body, EventBody::RunFinished { .. });
                return Ok(Some(event));
            }
            let page = self
                .store
                .event_page(self.session, self.sequence, PAGE_SIZE)
                .await?;
            if page.is_empty() {
                tokio::time::sleep(self.idle_wait).await;
            } else {
                self.buffer.extend(page);
            }
        }
    }
}
