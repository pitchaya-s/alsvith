use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    ActionArgs, BUILTIN_LAYOUTS, GridLayout, Keys, OnboardingSettings, actions::PickerDefaults,
    enabled_by_default, hooks, presentation,
};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Ui {
    pub theme: String,
    pub layout: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub layouts: BTreeMap<String, GridLayout>,
    pub input: String,
    pub mouse: bool,
    pub enhanced_keys: bool,
    pub editor: Option<Vec<String>>,
    pub reading_width: Option<u16>,
    pub composer_lines: u16,
    pub keys: Keys,
    pub picker: PickerDefaults,
    pub reviews: PromptSettings,
    pub questions: PromptSettings,
    pub actions: BTreeMap<String, ActionBinding>,
    pub hooks: Vec<hooks::Hook>,
    pub presentation: presentation::Presentation,
    pub onboarding: OnboardingSettings,
    pub status: Statusline,
    pub tools: BTreeMap<String, Disclosure>,
}

impl Default for Ui {
    fn default() -> Self {
        Self {
            theme: "terminal".into(),
            layout: "conversation".into(),
            layouts: BTreeMap::new(),
            input: "standard".into(),
            mouse: true,
            enhanced_keys: true,
            editor: None,
            reading_width: None,
            composer_lines: 7,
            keys: Keys::default(),
            picker: PickerDefaults::default(),
            reviews: PromptSettings::default(),
            questions: PromptSettings::default(),
            actions: BTreeMap::new(),
            hooks: Vec::new(),
            presentation: presentation::Presentation::default(),
            onboarding: OnboardingSettings::default(),
            status: Statusline::default(),
            tools: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PromptSettings {
    pub auto_open: PromptAutoOpen,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptAutoOpen {
    #[default]
    Local,
    Always,
    Manual,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ActionBinding {
    pub action: String,
    pub args: Option<ActionArgs>,
    pub label: String,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
    #[serde(default)]
    pub takes_argument: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
}

impl Ui {
    pub fn has_layout(&self, name: &str) -> bool {
        BUILTIN_LAYOUTS.contains(&name) || self.layouts.contains_key(name)
    }

    pub fn action_binding(&self, name: &str) -> Option<&ActionBinding> {
        self.actions
            .get(name)
            .filter(|binding| binding.enabled)
            .or_else(|| {
                self.actions.values().find(|binding| {
                    binding.enabled && binding.aliases.iter().any(|alias| alias == name)
                })
            })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Disclosure {
    Collapsed,
    Expanded,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Statusline {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
}

impl Default for Statusline {
    fn default() -> Self {
        Self {
            left: vec![
                "policy".into(),
                "archive".into(),
                "imported".into(),
                "workspace".into(),
                "profile".into(),
            ],
            center: vec!["run".into()],
            right: vec![
                "model".into(),
                "effort".into(),
                "context".into(),
                "todo".into(),
                "tasks".into(),
            ],
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub accent: Option<String>,
    pub muted: Option<String>,
    pub warning: Option<String>,
    pub success: Option<String>,
    pub composer_background: Option<String>,
    pub composer_foreground: Option<String>,
}

pub const UI_ACTIONS: &[&str] = &[
    "commands.open",
    "picker.move",
    "picker.accept",
    "picker.dismiss",
    "picker.clear_query",
    "picker.delete_query_char",
    "picker.toggle",
    "picker.cancel",
    "picker.organize",
    "picker.edit",
    "picker.reconnect",
    "session.new",
    "sessions.open",
    "provider.open",
    "model.open",
    "effort.open",
    "layout.open",
    "layout.reset",
    "profile.open",
    "agents.open",
    "agents.cycle",
    "agents.select",
    "policy.open",
    "policy.cycle",
    "review.open",
    "grants.open",
    "edits.open",
    "checkpoints.open",
    "checkpoint.save",
    "question.open",
    "plan.open",
    "tasks.open",
    "queue.open",
    "session.resume",
    "session.branch",
    "session.fork",
    "session.rewind",
    "session.timeline",
    "session.redo",
    "session.branches",
    "session.organize",
    "session.export",
    "session.import",
    "session.rename",
    "session.move",
    "session.tag",
    "session.untag",
    "session.archive",
    "session.unarchive",
    "session.steer",
    "session.plan",
    "session.pause",
    "session.continue",
    "source.attach",
    "source.clear",
    "config.reload",
    "application.quit",
    "editor.external",
    "transcript.copy",
    "editor.complete_or_focus",
    "editor.submit",
    "memory.open",
    "memory.save",
    "context.open",
    "context.compact",
    "history.open",
    "tools.open",
    "mcp.open",
    "skills.open",
    "skill.use",
    "workspace.open",
    "history.previous",
    "history.next",
    "editor.undo",
    "editor.redo",
    "editor.newline",
    "transcript.next",
    "transcript.previous",
    "transcript.scroll_up",
    "transcript.scroll_down",
    "transcript.page_up",
    "transcript.page_down",
    "transcript.first",
    "transcript.older_page",
    "transcript.newer_page",
    "transcript.follow",
    "transcript.toggle",
    "transcript.open_source",
    "focus.toggle",
    "panel.focus",
    "submap.leave",
    "submap.reset",
];

pub(super) const SUGGESTION_ACTIONS: &[&str] = &[
    "suggestions.previous",
    "suggestions.next",
    "suggestions.page_previous",
    "suggestions.page_next",
    "suggestions.accept",
    "suggestions.dismiss",
];
