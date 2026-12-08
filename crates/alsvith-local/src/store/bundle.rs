use alsvith_core::{Effect, Event, EventBody};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use crate::session::{
    ImportedHistory, ImportedSession, SessionBundle, SessionEdit, SessionOrganization,
    bundle::{BundleTurn, MAX_BUNDLE_BYTES, portable_event},
};

use super::{
    SessionPreset, Store,
    events::{record_inherited_restorations, restored_edits},
    journal::write_event,
    organization, presets, session_exists,
    transcript::{fork_draft, save_fork_draft, settled_turns},
};

impl Store {
    /// Reads organization and settled transcript from one SQLite snapshot.
    pub async fn session_bundle(&self, source: Uuid) -> Result<SessionBundle> {
        self.read(move |db| {
            ensure!(session_exists(db, source)?, "session {source} does not exist");
            let key = source.to_string();
            let organization = organization::load(db, &key)?;
            let selected = settled_turns(db, source, None)?;
            let mut restored = restored_edits(db, source, 0)?;
            let mut inherited_restorations = Vec::new();
            let mut statement = db.prepare(
                "SELECT body FROM events WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 ORDER BY seq",
            )?;
            let mut turns = Vec::with_capacity(selected.len());
            let mut bytes = 0usize;
            for turn in selected {
                let draft = fork_draft(db, &key, &turn)?;
                let mut rows = statement.query(params![&key, turn.start, turn.end])?;
                let mut events = Vec::new();
                while let Some(row) = rows.next()? {
                    let body = row.get_ref(0)?.as_str()?;
                    let mut body = serde_json::from_str::<Event>(body)?.body;
                    if portable_event(&mut body) {
                        if let EventBody::ToolStarted { id, plan, .. } = &body
                            && plan.effect == Effect::WorkspaceEdit
                            && restored.remove(id)
                        {
                            inherited_restorations.push(*id);
                        }
                        bytes += serde_json::to_vec(&body)?.len() + 1;
                        ensure!(bytes <= MAX_BUNDLE_BYTES, "conversation bundle exceeds 64 MiB");
                        events.push(body);
                    }
                }
                if let Some(prompt) = &draft.prompt {
                    bytes += prompt.len();
                    ensure!(bytes <= MAX_BUNDLE_BYTES, "conversation bundle exceeds 64 MiB");
                }
                turns.push(BundleTurn { draft, events });
            }
            let mut bundle = SessionBundle {
                source_session: source, organization, turns, restored_edits: inherited_restorations,
            };
            bundle.validate().context("build a settled conversation bundle")?;
            Ok(bundle)
        }).await
    }

    pub(crate) async fn import_session_bundle(
        &self,
        mut bundle: SessionBundle,
        scope: String,
        model: String,
        workspace: Option<String>,
        preset: SessionPreset,
    ) -> Result<ImportedSession> {
        let bundle = tokio::task::spawn_blocking(move || {
            bundle.validate()?;
            Ok::<_, anyhow::Error>(bundle)
        })
        .await
        .context("conversation validation worker stopped")??;
        let session_id = Uuid::new_v4();
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let details = validate_organization(&tx, bundle.organization)?;
            let imported = ImportedSession {
                session_id,
                source_session: bundle.source_session,
                turns: bundle.turns.len(),
                archived: details.archived(),
            };
            let key = session_id.to_string();
            tx.execute(
                "INSERT INTO sessions (id, scope, model, workspace) VALUES (?1, ?2, ?3, ?4)",
                params![&key, scope, model, workspace],
            )?;
            presets::write(&tx, &key, &preset)?;
            if details != SessionOrganization::default() {
                organization::write(&tx, &key, &details)?;
            }
            let mut sequence = 0;
            for turn in bundle.turns {
                let run_id = Uuid::new_v4();
                for body in turn.events {
                    sequence += 1;
                    let is_prompt = matches!(body, EventBody::UserMessage { .. });
                    write_event(
                        &tx,
                        &key,
                        &Event {
                            session_id,
                            run_id,
                            sequence: Some(sequence),
                            body,
                        },
                    )?;
                    if is_prompt {
                        save_fork_draft(&tx, &key, sequence, &turn.draft)?;
                    }
                }
            }
            tx.execute(
                "INSERT INTO session_imports (session_id, source_session, through_sequence) VALUES (?1, ?2, ?3)",
                params![&key, imported.source_session.to_string(), sequence],
            )?;
            record_inherited_restorations(&tx, session_id, bundle.restored_edits)?;
            tx.commit()?;
            Ok(imported)
        })
        .await
    }
}

pub(super) fn read_origin(db: &Connection, session: &str) -> Result<Option<ImportedHistory>> {
    let fields: Option<(String, i64, String)> = db
        .query_row(
            "SELECT source_session, through_sequence, imported_at FROM session_imports WHERE session_id = ?1",
            [session],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    fields
        .map(|(source, through_sequence, imported_at)| {
            Ok(ImportedHistory {
                source_session: Uuid::parse_str(&source)?,
                through_sequence,
                imported_at,
            })
        })
        .transpose()
}

pub(super) fn inherit_origin(
    db: &Connection,
    source: &str,
    child: &str,
    through: i64,
) -> Result<()> {
    db.execute(
        "INSERT INTO session_imports (session_id, source_session, through_sequence, imported_at)
         SELECT ?2, source_session, min(through_sequence, ?3), imported_at FROM session_imports
         WHERE session_id = ?1 AND through_sequence > 0",
        params![source, child, through],
    )?;
    Ok(())
}

fn validate_organization(
    db: &Connection,
    details: SessionOrganization,
) -> Result<SessionOrganization> {
    let archived = details.archived();
    let time = details.archived_at.unwrap_or_default();
    if archived {
        let valid: bool = db.query_row(
            "SELECT coalesce(datetime(?1, '+0 seconds') = ?1, 0)",
            [&time],
            |row| row.get(0),
        )?;
        ensure!(valid, "invalid archive time in conversation bundle");
    }
    let mut normalized = SessionOrganization::default();
    SessionEdit::Replace {
        title: details.title,
        folder: details.folder,
        tags: details.tags.into_iter().collect(),
        archived,
    }
    .apply(&mut normalized, time)?;
    Ok(normalized)
}
