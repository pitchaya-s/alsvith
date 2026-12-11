use alsvith_core::validate_prompt;
use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, params};

use crate::session::{TurnInput, history::ForkDraft};

use super::SettledTurn;

pub(in crate::store) fn fork_draft(
    database: &Connection,
    source: &str,
    turn: &SettledTurn,
) -> Result<ForkDraft> {
    let inherited = database
        .prepare_cached(
            "SELECT prompt, has_sources FROM branch_prompts WHERE session_id=?1 AND sequence=?2",
        )?
        .query_row(params![source, turn.point.sequence], |row| {
            Ok(ForkDraft {
                prompt: Some(row.get(0)?),
                has_sources: row.get(1)?,
            })
        })
        .optional()?;
    if let Some(inherited) = inherited {
        return Ok(inherited);
    }
    let stored: Option<String> = database
        .prepare_cached("SELECT input FROM turn_queue WHERE request_id = ?1")?
        .query_row([turn.run_id.to_string()], |row| row.get(0))
        .optional()?;
    let Some(json) = stored else {
        return Ok(ForkDraft::default());
    };
    let input: TurnInput = serde_json::from_str(&json)?;
    // Drafts resubmit as ordinary chat. A leading slash invokes a command.
    let editable = !turn.planning
        && input.plan.is_none()
        && input.planning.is_none()
        && input.output_schema.is_none()
        && input.subsequent.is_empty()
        && input.extra_instructions.is_empty()
        && input.workspace_skill_sources.is_empty()
        && !input.prompt.trim_start().starts_with('/')
        && validate_prompt(&input.prompt).is_ok();
    Ok(ForkDraft {
        prompt: editable.then_some(input.prompt),
        has_sources: !input.attachments.is_empty()
            || !input.pictures.is_empty()
            || !input.excerpts.is_empty(),
    })
}

pub(in crate::store) fn save_fork_draft(
    database: &Connection,
    session: &str,
    sequence: i64,
    draft: &ForkDraft,
) -> Result<()> {
    if let Some(prompt) = &draft.prompt {
        database.prepare_cached(
            "INSERT INTO branch_prompts (session_id, sequence, prompt, has_sources) VALUES (?1, ?2, ?3, ?4)",
        )?.execute(params![session, sequence, prompt, draft.has_sources])?;
    }
    Ok(())
}
