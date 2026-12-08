use std::path::PathBuf;

use anyhow::{Context, Result};
use rusqlite::{Connection, Row, params};
use serde::{Deserialize, Serialize};

use crate::config::schedule::{FileChange, FileTrigger};

pub(crate) struct FileSnapshot {
    pub sha256: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct FileMonitorState {
    pub baseline_sha256: Option<String>,
    pub pending: Option<PendingFile>,
}

#[derive(Debug, Serialize)]
pub struct PendingFile {
    pub sha256: Option<String>,
    pub first_seen_ms: i64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct FileEvent {
    pub path: PathBuf,
    pub change: FileChange,
    pub previous_sha256: Option<String>,
    pub sha256: Option<String>,
    pub first_seen_ms: i64,
}

pub(super) enum FilePoll {
    Wait {
        pending: Option<PendingFile>,
        next_due: i64,
    },
    Change {
        event: FileEvent,
        due: i64,
    },
}

pub(super) fn read_state(row: &Row<'_>, first: usize) -> rusqlite::Result<FileMonitorState> {
    let first_seen: Option<i64> = row.get(first + 2)?;
    Ok(FileMonitorState {
        baseline_sha256: row.get(first)?,
        pending: first_seen
            .map(|first_seen_ms| -> rusqlite::Result<_> {
                Ok(PendingFile {
                    sha256: row.get(first + 1)?,
                    first_seen_ms,
                })
            })
            .transpose()?,
    })
}

pub(super) fn initialize(db: &Connection, key: &str, baseline: FileSnapshot) -> Result<()> {
    db.execute(
        "INSERT INTO schedule_file_monitors (schedule_id, baseline_sha256) VALUES (?1, ?2)",
        params![key, baseline.sha256],
    )?;
    Ok(())
}

pub(super) fn observe(
    watch: &FileTrigger,
    state: FileMonitorState,
    snapshot: FileSnapshot,
    now: i64,
) -> Result<FilePoll> {
    let Some(change) =
        FileChange::between(state.baseline_sha256.as_deref(), snapshot.sha256.as_deref())
    else {
        return Ok(FilePoll::Wait {
            pending: None,
            next_due: watch.next_poll(now)?,
        });
    };
    let first_seen_ms = state
        .pending
        .filter(|pending| pending.sha256 == snapshot.sha256)
        .map_or(now, |pending| pending.first_seen_ms);
    let due = first_seen_ms
        .checked_add(watch.debounce_ms())
        .context("file monitor debounce is out of range")?;
    if now < due {
        return Ok(FilePoll::Wait {
            pending: Some(PendingFile {
                sha256: snapshot.sha256,
                first_seen_ms,
            }),
            next_due: watch.next_poll(now)?.min(due),
        });
    }
    Ok(FilePoll::Change {
        event: FileEvent {
            path: watch.path.clone(),
            change,
            previous_sha256: state.baseline_sha256,
            sha256: snapshot.sha256,
            first_seen_ms,
        },
        due,
    })
}

pub(super) fn record_change(
    db: &Connection,
    key: &str,
    sequence: i64,
    event: FileEvent,
) -> Result<()> {
    db.execute(
        "INSERT INTO schedule_file_events (sequence, event) VALUES (?1, ?2)",
        params![sequence, serde_json::to_string(&event)?],
    )?;
    db.execute(
        "UPDATE schedule_file_monitors
         SET baseline_sha256 = ?2, pending_sha256 = NULL, first_seen_ms = NULL WHERE schedule_id = ?1",
        params![key, event.sha256],
    )?;
    Ok(())
}

pub(super) fn record_pending(
    db: &Connection,
    key: &str,
    pending: Option<PendingFile>,
    next_due: i64,
) -> Result<()> {
    let first_seen = pending.as_ref().map(|pending| pending.first_seen_ms);
    let sha256 = pending.and_then(|pending| pending.sha256);
    db.execute(
        "UPDATE schedule_file_monitors SET pending_sha256 = ?2, first_seen_ms = ?3
         WHERE schedule_id = ?1 AND (pending_sha256 IS NOT ?2 OR first_seen_ms IS NOT ?3)",
        params![key, sha256, first_seen],
    )?;
    db.execute(
        "UPDATE schedules SET next_due_ms = ?2 WHERE id = ?1",
        params![key, next_due],
    )?;
    Ok(())
}
