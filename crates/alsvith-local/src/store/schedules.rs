mod advance;
mod control;
mod events;
mod files;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, params, types::Type};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Store, goals, workflows::PreparedWorkflow};
use crate::{automation::AutomationEvent, config::schedule::Schedule};

pub(crate) use advance::{ScheduleObservation, ScheduleWorker};
pub use control::ScheduleControl;
pub(super) use events::workflow_event_source;
pub(crate) use files::FileSnapshot;
pub use files::{FileEvent, FileMonitorState, PendingFile};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleState {
    Active,
    Paused,
    Blocked,
    Finished,
    Cancelled,
}

impl ScheduleState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Blocked => "blocked",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
        }
    }

    fn is_terminal(self) -> bool {
        matches!(self, Self::Finished | Self::Cancelled)
    }

    fn read(row: &Row<'_>, column: usize) -> rusqlite::Result<Self> {
        let value: String = row.get(column)?;
        Ok(match value.as_str() {
            "active" => Self::Active,
            "paused" => Self::Paused,
            "blocked" => Self::Blocked,
            "finished" => Self::Finished,
            "cancelled" => Self::Cancelled,
            _ => {
                return Err(rusqlite::Error::FromSqlConversionFailure(
                    column,
                    Type::Text,
                    std::io::Error::new(std::io::ErrorKind::InvalidData, "unknown schedule state")
                        .into(),
                ));
            }
        })
    }
}

#[derive(Debug, Serialize)]
pub struct ScheduleInfo {
    pub id: Uuid,
    pub name: String,
    pub workflow: String,
    pub profile: String,
    pub workspace: Option<String>,
    pub state: ScheduleState,
    pub next_due_ms: Option<i64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub event_driven: bool,
    pub launches: u32,
    pub detail: String,
    pub created_at: String,
}

#[derive(Debug, Serialize)]
pub struct SavedSchedule {
    #[serde(flatten)]
    pub info: ScheduleInfo,
    pub definition: Schedule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file_monitor: Option<FileMonitorState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_cursor: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct ScheduleEvent {
    pub sequence: i64,
    pub kind: String,
    pub detail: String,
    pub due_ms: Option<i64>,
    pub coalesced_since_ms: Option<i64>,
    pub workflow_run_id: Option<Uuid>,
    pub recorded_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<FileEvent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<AutomationEvent>,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Binding {
    pub target: goals::GoalEnvironment,
    pub workflow: PreparedWorkflow,
}

const FIELDS: &str =
    "id, name, workflow, profile, workspace, state, next_due_ms, launches, detail, created_at,
     coalesce(json_extract(definition, '$.trigger.kind') = 'event', 0)";

impl Store {
    pub async fn schedules(&self, limit: u16) -> Result<Vec<ScheduleInfo>> {
        ensure!(limit > 0, "list limit must be positive");
        self.read(move |db| {
            let mut query = db.prepare(&format!(
                "SELECT {FIELDS} FROM schedules ORDER BY rowid DESC LIMIT ?1"
            ))?;
            Ok(query
                .query_map([limit], summary)?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub async fn schedule(&self, id: Uuid) -> Result<SavedSchedule> {
        self.read(move |db| load(db, id)).await
    }

    pub async fn schedule_history(&self, id: Uuid, limit: u16) -> Result<Vec<ScheduleEvent>> {
        ensure!(limit > 0, "history limit must be positive");
        self.read(move |db| {
            let key = id.to_string();
            let mut query = db.prepare(&format!(
                "SELECT h.sequence, h.kind, h.detail, coalesce(h.due_ms, a.recorded_ms),
                        h.coalesced_since_ms, h.workflow_run_id, h.recorded_at,
                        coalesce(f.event, 'null'), {event_fields}
                 FROM schedule_history h LEFT JOIN schedule_file_events f ON f.sequence = h.sequence
                 LEFT JOIN schedule_event_receipts receipt ON receipt.sequence = h.sequence
                 LEFT JOIN automation_events a ON a.id = receipt.event_id
                 WHERE h.schedule_id = ?1 ORDER BY h.sequence DESC LIMIT ?2",
                event_fields = events::FIELDS,
            ))?;
            let events = query
                .query_map(params![key, limit], |row| {
                    Ok(ScheduleEvent {
                        sequence: row.get(0)?,
                        kind: row.get(1)?,
                        detail: row.get(2)?,
                        due_ms: row.get(3)?,
                        coalesced_since_ms: row.get(4)?,
                        workflow_run_id: goals::optional_uuid(row, 5)?,
                        recorded_at: row.get(6)?,
                        file: goals::decode(row, 7)?,
                        event: row
                            .get::<_, Option<i64>>(8)?
                            .map(|_| events::read_event(row, 8))
                            .transpose()?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            ensure!(!events.is_empty(), "schedule {id} does not exist");
            Ok(events)
        })
        .await
    }
}

fn load(db: &Connection, id: Uuid) -> Result<SavedSchedule> {
    db.query_row(
        &format!(
            "SELECT {FIELDS}, definition, f.schedule_id IS NOT NULL,
                    f.baseline_sha256, f.pending_sha256, f.first_seen_ms, b.cursor
             FROM schedules s LEFT JOIN schedule_file_monitors f ON f.schedule_id = s.id
             LEFT JOIN schedule_event_subscriptions b ON b.schedule_id = s.id
             WHERE s.id = ?1"
        ),
        [id.to_string()],
        |row| {
            Ok(SavedSchedule {
                info: summary(row)?,
                definition: goals::decode(row, 11)?,
                file_monitor: row
                    .get::<_, bool>(12)?
                    .then(|| files::read_state(row, 13))
                    .transpose()?,
                event_cursor: row.get(16)?,
            })
        },
    )
    .optional()?
    .with_context(|| format!("schedule {id} does not exist"))
}

fn summary(row: &Row<'_>) -> rusqlite::Result<ScheduleInfo> {
    let next: Option<i64> = row.get(6)?;
    let event_driven = row.get(10)?;
    Ok(ScheduleInfo {
        id: goals::uuid(&row.get::<_, String>(0)?, 0)?,
        name: row.get(1)?,
        workflow: row.get(2)?,
        profile: row.get(3)?,
        workspace: row.get(4)?,
        state: ScheduleState::read(row, 5)?,
        next_due_ms: next.filter(|time| *time != events::WAITING),
        event_driven,
        launches: row.get(7)?,
        detail: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn record(db: &Connection, id: &str, kind: &str, detail: &str) -> Result<()> {
    db.execute(
        "INSERT INTO schedule_history (schedule_id, kind, detail) VALUES (?1, ?2, ?3)",
        params![id, kind, detail],
    )?;
    Ok(())
}
