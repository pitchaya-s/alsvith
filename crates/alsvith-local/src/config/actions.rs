use std::{
    collections::BTreeMap,
    num::{NonZeroU16, NonZeroU32},
};

use crate::session::{ArchiveView, Scheduling, organization};
use alsvith_protocol::{GrantScope, RememberApproval};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{ListScope, PickerContext};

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

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PickerDefaults {
    pub sort_by: PickerSort,
    pub placement: PickerPlacement,
    pub placements: BTreeMap<PickerContext, PickerPlacement>,
    pub popup_width: u16,
    pub popup_height: u16,
    pub command_pins: Vec<String>,
    /// The most of a row's width, in percent, that the name column takes beside the detail.
    pub name_share: u8,
    /// Show the key bound to each command in the command palette.
    pub show_keys: bool,
}

impl Default for PickerDefaults {
    fn default() -> Self {
        Self {
            sort_by: PickerSort::default(),
            placement: PickerPlacement::default(),
            placements: BTreeMap::new(),
            popup_width: 88,
            popup_height: 18,
            command_pins: Vec::new(),
            name_share: 60,
            show_keys: true,
        }
    }
}

impl PickerDefaults {
    pub fn placement_for(
        &self,
        context: PickerContext,
        override_: Option<PickerPlacement>,
    ) -> PickerPlacement {
        override_
            .or_else(|| self.placements.get(&context).copied())
            .unwrap_or(self.placement)
    }

    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.command_pins.len() <= 16
                && self.command_pins.iter().all(|name| name.len() <= 161
                    && name.split(':').all(|part| super::validate_id(part).is_ok())),
            "ui.picker.command_pins accepts up to 16 command names without the leading slash"
        );
        ensure!(
            (44..=144).contains(&self.popup_width),
            "ui.picker.popup_width must be from 44 to 144"
        );
        ensure!(
            (10..=36).contains(&self.popup_height),
            "ui.picker.popup_height must be from 10 to 36"
        );
        ensure!(
            (20..=80).contains(&self.name_share),
            "ui.picker.name_share must be from 20 to 80"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerPlacement {
    #[default]
    Fullscreen,
    Inspector,
    Popup,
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
                | "display.open"
                | "theme.open"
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
                | "display.open"
                | "theme.open"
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
                "editor.submit"
                    | "session.plan"
                    | "session.code_review"
                    | "plan.apply"
                    | "plan.submit_revision"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picker_name_share_stays_between_a_fifth_and_four_fifths_of_the_row() {
        for (name_share, valid) in [(19, false), (20, true), (60, true), (80, true), (81, false)] {
            let picker = PickerDefaults {
                name_share,
                ..PickerDefaults::default()
            };
            assert_eq!(picker.validate().is_ok(), valid, "{name_share}");
        }
    }
}
