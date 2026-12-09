mod file;

use std::{collections::HashSet, io::Read};

use alsvith_core::{
    Effect, EventBody, MAX_REASONING_SUMMARY_BYTES, validate_images, validate_prompt,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    SessionOrganization,
    history::{ForkDraft, TurnHistory},
    user_prompt,
};

pub(crate) const MAX_BUNDLE_BYTES: usize = 64 * 1024 * 1024;

/// A portable snapshot of settled conversation history and its organization.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionBundle {
    pub(crate) source_session: Uuid,
    pub(crate) organization: SessionOrganization,
    pub(crate) turns: Vec<BundleTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) restored_edits: Vec<Uuid>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BundleTurn {
    #[serde(default)]
    pub(crate) draft: ForkDraft,
    pub(crate) events: Vec<EventBody>,
}

#[derive(Debug, Serialize)]
pub struct ImportedSession {
    pub session_id: Uuid,
    pub source_session: Uuid,
    pub turns: usize,
    pub archived: bool,
}

#[derive(Debug, Serialize)]
pub struct ImportedHistory {
    pub source_session: Uuid,
    pub through_sequence: i64,
    pub imported_at: String,
}

impl SessionBundle {
    pub fn read(input: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        input
            .take(MAX_BUNDLE_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .context("read conversation bundle")?;
        check_size(bytes.len())?;
        serde_json::from_slice(&bytes).context("decode conversation bundle JSON")
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self).context("encode conversation bundle")?;
        bytes.push(b'\n');
        check_size(bytes.len())?;
        Ok(bytes)
    }

    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }

    pub(crate) fn validate(&mut self) -> Result<()> {
        for (index, turn) in self.turns.iter_mut().enumerate() {
            turn.validate()
                .with_context(|| format!("invalid conversation turn {}", index + 1))?;
        }
        if !self.restored_edits.is_empty() {
            let restored: HashSet<_> = self.restored_edits.iter().copied().collect();
            ensure!(
                restored.len() == self.restored_edits.len(),
                "conversation bundle repeats a restored workspace edit"
            );
            let mut recorded = HashSet::with_capacity(restored.len());
            for event in self.turns.iter().flat_map(|turn| &turn.events) {
                if let EventBody::ToolStarted { id, plan, .. } = event
                    && restored.contains(id)
                {
                    ensure!(
                        plan.effect == Effect::WorkspaceEdit && recorded.insert(*id),
                        "restoration refers to an ambiguous or non-workspace effect"
                    );
                }
            }
            ensure!(
                recorded.len() == restored.len(),
                "restoration refers to a workspace edit outside the bundled turns"
            );
        }
        Ok(())
    }
}

fn check_size(bytes: usize) -> Result<()> {
    ensure!(
        bytes <= MAX_BUNDLE_BYTES,
        "conversation bundle exceeds 64 MiB"
    );
    Ok(())
}

impl BundleTurn {
    fn validate(&mut self) -> Result<()> {
        for event in &mut self.events {
            ensure!(
                portable_event(event),
                "event is outside the portable transcript"
            );
        }
        let (planning, after_start) = match self.events.as_slice() {
            [EventBody::RunStarted { planning, .. }, tail @ ..] => (*planning, tail),
            events => (false, events),
        };
        let [
            EventBody::UserMessage { text, images },
            middle @ ..,
            EventBody::RunFinished { outcome, .. },
        ] = after_start
        else {
            bail!("expected one user message and a terminal outcome");
        };
        validate_prompt(text)?;
        validate_images(images)?;
        if let Some(prompt) = &self.draft.prompt {
            validate_prompt(prompt)?;
            ensure!(
                !planning && !prompt.trim_start().starts_with('/') && prompt == user_prompt(text),
                "saved draft differs from the recorded user prompt"
            );
        }
        ensure!(
            matches!(
                outcome.as_str(),
                "completed" | "blocked" | "cancelled" | "failed"
            ),
            "the turn has no settled outcome"
        );
        let mut history = TurnHistory::default();
        for (index, event) in middle.iter().enumerate() {
            match event {
                EventBody::UserSteering { text, .. } => validate_prompt(text)?,
                EventBody::ModelFinished {
                    response,
                    reasoning_summary,
                } => {
                    response.validate()?;
                    ensure!(
                        reasoning_summary.len() <= MAX_REASONING_SUMMARY_BYTES,
                        "reasoning summary exceeds the size limit"
                    );
                }
                _ => {}
            }
            ensure!(
                history.record(event),
                "invalid event order in turn body at entry {}",
                index + 1
            );
        }
        ensure!(history.is_settled(), "the turn has unfinished tool calls");
        if outcome == "completed" {
            ensure!(
                matches!(middle.last(), Some(EventBody::ModelFinished { response, .. }) if response.calls.is_empty()),
                "a completed turn requires a final model reply"
            );
        }
        Ok(())
    }
}

/// Removes live execution data while retaining the observed transcript.
pub(crate) fn portable_event(event: &mut EventBody) -> bool {
    match event {
        EventBody::RunStarted { recovery, .. } => *recovery = None,
        EventBody::ModelFinished { response, .. } => {
            for call in &mut response.calls {
                call.continuation = None;
            }
        }
        EventBody::ApprovalRequired { review } => review.remember = None,
        EventBody::ToolStarted { recovery_hint, .. } => *recovery_hint = None,
        EventBody::UserMessage { .. }
        | EventBody::UserSteering { .. }
        | EventBody::ApprovalResolved { .. }
        | EventBody::ApprovalReused { .. }
        | EventBody::QuestionAsked { .. }
        | EventBody::QuestionReplied { .. }
        | EventBody::ToolFinished { .. }
        | EventBody::RunFinished { .. } => {}
        _ => return false,
    }
    true
}
