mod draft;
mod revisions;
mod turns;

use std::collections::{BTreeMap, BTreeSet};

use alsvith_core::{Event, EventBody, Status};
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use super::{Store, session_exists};

pub use crate::session::history::ForkDraft;
pub(super) use draft::{fork_draft, save_fork_draft};
pub(crate) use revisions::ConversationSelection;
pub use revisions::{
    ConversationPreview, ConversationReceipt, ConversationTarget, SavedConversationView,
};
pub(super) use revisions::{Revision, active_view};
pub use turns::ForkPoint;
pub(super) use turns::{SettledTurn, settled_turns};

const MAX_ROWS: u32 = 64;
const MAX_BYTES: usize = 1536 * 1024;
const VISIBLE: &str = "
    (json_extract(body, '$.event') IN ('user_message', 'user_steering', 'tool_finished', 'context_compacted',
                                     'workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited')
     OR (json_extract(body, '$.event') = 'model_finished'
         AND (json_extract(body, '$.response.text') <> ''
              OR json_extract(body, '$.reasoning_summary') <> ''))
     OR (json_extract(body, '$.event') = 'run_finished'
         AND json_extract(body, '$.outcome') <> 'completed')
     OR (json_extract(body, '$.event') = 'effect_acknowledged'
         AND json_extract(body, '$.restored') = 1))";

#[derive(Clone, Copy)]
pub enum TranscriptPosition {
    Before(i64),
    Around(i64),
    After(i64),
}

/// A bounded, committed slice of the transcript. The anchor identifies a visible event.
pub struct TranscriptPage {
    pub events: Vec<Event>,
    pub anchor: i64,
    pub edit_previews: BTreeMap<Uuid, String>,
}

impl Store {
    pub async fn transcript_page(
        &self,
        session: Uuid,
        position: TranscriptPosition,
    ) -> Result<Option<TranscriptPage>> {
        let cursor = match position {
            TranscriptPosition::Before(cursor)
            | TranscriptPosition::Around(cursor)
            | TranscriptPosition::After(cursor) => cursor,
        };
        ensure!(cursor > 0, "transcript cursor must be positive");
        self.read(move |database| {
            ensure!(
                session_exists(database, session)?,
                "session {session} does not exist"
            );
            let key = session.to_string();
            let mut edit_previews = BTreeMap::new();
            let events = match position {
                TranscriptPosition::Before(_) => {
                    scan(database, &key, cursor, "<", "DESC", &mut edit_previews)?
                }
                TranscriptPosition::Around(_) => {
                    let mut events =
                        scan(database, &key, cursor, "<=", "DESC", &mut edit_previews)?;
                    events.extend(scan(
                        database,
                        &key,
                        cursor,
                        ">",
                        "ASC",
                        &mut edit_previews,
                    )?);
                    events
                }
                TranscriptPosition::After(_) => {
                    scan(database, &key, cursor, ">", "ASC", &mut edit_previews)?
                }
            };
            let anchor = match position {
                TranscriptPosition::Before(_) => events.last().and_then(|event| event.sequence),
                TranscriptPosition::Around(_) => events
                    .iter()
                    .find(|event| event.sequence == Some(cursor))
                    .and_then(|event| event.sequence),
                TranscriptPosition::After(_) => events.first().and_then(|event| event.sequence),
            };
            Ok(anchor.map(|anchor| TranscriptPage {
                events,
                anchor,
                edit_previews,
            }))
        })
        .await
    }
}

fn scan(
    database: &Connection,
    session: &str,
    cursor: i64,
    comparison: &str,
    order: &str,
    edit_previews: &mut BTreeMap<Uuid, String>,
) -> Result<Vec<Event>> {
    let mut statement = database.prepare(&format!(
        "SELECT seq, body FROM conversation_events WHERE session_id = ?1 AND seq {comparison} ?2
         AND {VISIBLE} ORDER BY seq {order} LIMIT ?3"
    ))?;
    let mut rows = statement.query(params![session, cursor, MAX_ROWS])?;
    let mut events = Vec::new();
    let mut used = 0usize;
    while let Some(row) = rows.next()? {
        let body = row.get_ref(1)?.as_str()?;
        if !events.is_empty() && used.saturating_add(body.len()) > MAX_BYTES {
            break;
        }
        let mut event: Event = serde_json::from_str(body)?;
        event.sequence = Some(row.get(0)?);
        let preview = edit_preview(database, session, &event, None)?;
        let bytes = body.len() + preview.as_ref().map_or(0, |(_, text)| text.len());
        if !events.is_empty() && used.saturating_add(bytes) > MAX_BYTES {
            break;
        }
        if let Some((id, text)) = preview {
            edit_previews.insert(id, text);
        }
        events.push(event);
        used += bytes;
    }
    if order == "DESC" {
        events.reverse();
    }
    Ok(events)
}

/// Supply the execution intent when the recent-event window begins after it.
pub(super) fn missing_edit_previews(
    database: &Connection,
    session: Uuid,
    events: &[Event],
) -> Result<BTreeMap<Uuid, String>> {
    let session = session.to_string();
    let known: BTreeSet<_> = events
        .iter()
        .filter_map(|event| match &event.body {
            EventBody::ToolStarted { id, .. } => Some(*id),
            _ => None,
        })
        .collect();
    let mut previews = BTreeMap::new();
    for event in events {
        if let Some((id, text)) = edit_preview(database, &session, event, Some(&known))? {
            previews.insert(id, text);
        }
    }
    Ok(previews)
}

fn edit_preview(
    database: &Connection,
    session: &str,
    event: &Event,
    known: Option<&BTreeSet<Uuid>>,
) -> Result<Option<(Uuid, String)>> {
    let EventBody::ToolFinished {
        id: Some(id),
        result,
    } = &event.body
    else {
        return Ok(None);
    };
    if result.status != Status::Completed
        || !matches!(
            result.name.as_str(),
            "files_edit" | "files_replace" | "files_patch"
        )
        || known.is_some_and(|ids| ids.contains(id))
    {
        return Ok(None);
    }
    let text = database
        .prepare_cached(
            "SELECT json_extract(body, '$.plan.preview') FROM conversation_events
         WHERE session_id = ?1 AND json_extract(body, '$.id') = ?2 AND seq < ?3
           AND json_extract(body, '$.event') = 'tool_started'
           AND json_extract(body, '$.plan.effect') = 'workspace_edit'
         LIMIT 1",
        )?
        .query_row(params![session, id.to_string(), event.sequence], |row| {
            row.get(0)
        })
        .optional()?;
    Ok(text.map(|text| (*id, text)))
}
