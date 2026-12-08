use std::num::{NonZeroU16, NonZeroU32};

use crate::session::{ArchiveView, Scheduling, organization};
use alsvith_protocol::{GrantScope, RememberApproval};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::ListScope;

/// Arguments belong to a single command or binding. Validate their applicability
/// when loading configuration so mistakes are caught before the terminal opens.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ActionArgs {
    pub query: Option<String>,
    pub sort_by: Option<PickerSort>,
    pub placement: Option<PickerPlacement>,
    pub text: Option<String>,
    pub scope: Option<AgentScope>,
    pub profile_first: Option<bool>,
    pub children: Option<TaskChildren>,
    pub list: Option<bool>,
    pub prune: Option<bool>,
    pub conversation: Option<ConversationList>,
    pub include_conversation: Option<bool>,
    pub stage_prompt: Option<bool>,
    pub delivery: Option<Scheduling>,
    pub list_scope: Option<ListScope>,
    pub archive: Option<ArchiveView>,
    pub folder: Option<String>,
    pub tags: Option<Vec<String>>,
    pub direction: Option<Direction>,
    pub steps: Option<NonZeroU16>,
    pub ttl_seconds: Option<NonZeroU32>,
    pub grant_scope: Option<GrantScope>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerSort {
    #[default]
    Relevance,
    Name,
    SourceOrder,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PickerDefaults {
    pub sort_by: PickerSort,
    pub placement: PickerPlacement,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerPlacement {
    #[default]
    Fullscreen,
    Inspector,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversationList {
    #[default]
    Turns,
    Saved,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentScope {
    All,
    Profile,
    Outside,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskChildren {
    #[default]
    Recent,
    Active,
    Hidden,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Next,
    Previous,
}

impl ActionArgs {
    pub fn remembered_approval(&self, max_seconds: u32) -> RememberApproval {
        RememberApproval {
            scope: self.grant_scope.unwrap_or_default(),
            seconds: self
                .ttl_seconds
                .map_or(900, NonZeroU32::get)
                .min(max_seconds),
        }
    }

    pub fn step_delta(&self) -> isize {
        let steps = self.steps.map_or(1, |steps| steps.get()) as isize;
        match self.direction.unwrap_or_default() {
            Direction::Next => steps,
            Direction::Previous => -steps,
        }
    }

    pub(super) fn validate(&self, action: &str) -> Result<()> {
        let picker = matches!(
            action,
            "commands.open"
                | "sessions.open"
                | "tasks.open"
                | "queue.open"
                | "history.open"
                | "tools.open"
                | "mcp.open"
                | "skills.open"
                | "provider.open"
                | "model.open"
                | "effort.open"
                | "layout.open"
                | "profile.open"
                | "agents.open"
                | "policy.open"
                | "review.open"
                | "grants.open"
                | "edits.open"
                | "checkpoints.open"
                | "session.fork"
                | "session.rewind"
                | "session.branches"
                | "session.timeline"
                | "question.open"
                | "plan.open"
                | "source.attach"
                | "skill.use"
                | "workspace.open"
        );
        let text = matches!(
            action,
            "provider.open"
                | "model.open"
                | "effort.open"
                | "layout.open"
                | "policy.open"
                | "source.attach"
                | "skill.use"
                | "agents.select"
                | "session.resume"
                | "session.export"
                | "session.import"
                | "session.rename"
                | "session.move"
                | "session.tag"
                | "session.untag"
                | "session.plan"
                | "session.steer"
                | "memory.save"
                | "checkpoint.save"
                | "editor.submit"
        );
        ensure!(
            picker || (self.query.is_none() && self.sort_by.is_none() && self.placement.is_none()),
            "{action} does not accept query, sort_by or placement"
        );
        ensure!(text || self.text.is_none(), "{action} does not accept text");
        ensure!(
            action == "checkpoints.open" || self.prune.is_none(),
            "{action} does not accept prune"
        );
        ensure!(
            action == "session.timeline" || self.conversation.is_none(),
            "{action} does not accept conversation"
        );
        ensure!(
            action == "session.rewind" || self.include_conversation.is_none(),
            "{action} does not accept include_conversation"
        );
        ensure!(
            action == "session.timeline"
                || (action == "session.rewind" && self.include_conversation == Some(true))
                || self.stage_prompt.is_none(),
            "{action} does not accept stage_prompt without a conversation rewind"
        );
        ensure!(
            matches!(action, "agents.open" | "agents.cycle") || self.scope.is_none(),
            "{action} does not accept scope"
        );
        ensure!(
            action == "agents.open" || self.profile_first.is_none(),
            "{action} does not accept profile_first"
        );
        ensure!(
            action == "tasks.open" || self.children.is_none(),
            "{action} does not accept children"
        );
        ensure!(
            matches!(action, "review.open" | "question.open") || self.list.is_none(),
            "{action} does not accept list"
        );
        ensure!(
            matches!(
                action,
                "editor.submit" | "session.plan" | "plan.apply" | "plan.submit_revision"
            ) || self.delivery.is_none(),
            "{action} does not accept delivery"
        );
        ensure!(
            self.list_scope.is_none()
                || action == "tasks.open"
                || (action == "sessions.open" && self.list_scope != Some(ListScope::Session)),
            "{action} does not accept this list_scope"
        );
        ensure!(
            action == "sessions.open"
                || (self.archive.is_none() && self.folder.is_none() && self.tags.is_none()),
            "{action} does not accept archive, folder or tags"
        );
        if let Some(folder) = &self.folder {
            organization::folder(folder)?;
        }
        if let Some(tags) = &self.tags {
            organization::tags(tags)?;
        }
        ensure!(
            matches!(
                action,
                "agents.cycle"
                    | "picker.move"
                    | "view.scroll"
                    | "question.move"
                    | "question.scroll"
            ) || self.direction.is_none(),
            "{action} does not accept direction"
        );
        ensure!(
            matches!(
                action,
                "picker.move" | "view.scroll" | "question.move" | "question.scroll"
            ) || self.steps.is_none(),
            "{action} does not accept steps"
        );
        ensure!(
            action == "review.remember"
                || (self.ttl_seconds.is_none() && self.grant_scope.is_none()),
            "{action} does not accept ttl_seconds or grant_scope"
        );
        ensure!(
            self.query
                .as_ref()
                .is_none_or(|text| !text.chars().any(char::is_control)),
            "{action} query must be on one line"
        );
        ensure!(
            self.text.is_none()
                || (self.query.is_none() && self.sort_by.is_none() && self.placement.is_none()),
            "{action} cannot combine a direct text argument with picker options"
        );
        Ok(())
    }
}
