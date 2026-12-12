mod defaults;
mod markdown;
mod template;
mod text;
pub(super) use text::valid_literal_color;
mod validation;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use defaults::DEFAULT_PRESENTATION_LUA;
pub use markdown::{CodeBlocks, Heading, Markdown, TableBorder, TableLayout, Tables};
pub use template::{Condition, Template, Token};
pub use text::{BlockSize, Marker, Reasoning, StyleSpec, TodoRow, TodoRows, UserMessage};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(from = "Overrides")]
pub struct Presentation {
    pub density: Density,
    pub edge_padding: u16,
    pub tool_preview: u16,
    pub edit_preview: u16,
    pub collapsed_marker: String,
    pub expanded_marker: String,
    pub inspector: Vec<String>,
    pub slots: Vec<Slot>,
    pub header: Vec<String>,
    pub status: StatusComponents,
    pub components: BTreeMap<String, Component>,
    pub tool_title: Template,
    pub renderers: BTreeMap<String, ToolRenderer>,
    pub labels: Labels,
    pub markdown: Markdown,
    pub welcome: Welcome,
    pub composer: ComposerPresentation,
    pub reasoning: Reasoning,
    pub todo: TodoRows,
    pub user_message: UserMessage,
    pub command_suggestions: CommandSuggestions,
    pub clipboard_toast: ClipboardToast,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoOverrides {
    pending: Option<TodoRow>,
    in_progress: Option<TodoRow>,
    done: Option<TodoRow>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Overrides {
    density: Option<Density>,
    edge_padding: Option<u16>,
    tool_preview: Option<u16>,
    edit_preview: Option<u16>,
    collapsed_marker: Option<String>,
    expanded_marker: Option<String>,
    inspector: Option<Vec<String>>,
    slots: Option<Vec<Slot>>,
    header: Option<Vec<String>>,
    status: Option<StatusOverrides>,
    components: Option<BTreeMap<String, Component>>,
    tool_title: Option<Template>,
    renderers: Option<BTreeMap<String, ToolRenderer>>,
    labels: Option<LabelOverrides>,
    markdown: Option<Markdown>,
    welcome: Option<WelcomeOverrides>,
    composer: Option<ComposerOverrides>,
    reasoning: Option<Reasoning>,
    todo: Option<TodoOverrides>,
    user_message: Option<UserMessage>,
    command_suggestions: Option<CommandSuggestionOverrides>,
    clipboard_toast: Option<ClipboardToast>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    pub enabled: bool,
    pub width: u16,
    pub header: Vec<String>,
    pub commands: Vec<String>,
    pub descriptions: BTreeMap<String, String>,
    pub command_style: StyleSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WelcomeOverrides {
    enabled: Option<bool>,
    width: Option<u16>,
    header: Option<Vec<String>>,
    commands: Option<Vec<String>>,
    descriptions: Option<BTreeMap<String, String>>,
    command_style: Option<StyleSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ComposerPresentation {
    pub focus_rail: bool,
    pub rail_style: StyleSpec,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ComposerOverrides {
    focus_rail: Option<bool>,
    rail_style: Option<StyleSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ClipboardToast {
    pub enabled: bool,
    pub text: String,
    pub duration_ms: u32,
    pub style: StyleSpec,
}

impl Default for ClipboardToast {
    fn default() -> Self {
        Self {
            enabled: true,
            text: "Copied".into(),
            duration_ms: 1800,
            style: StyleSpec {
                foreground: Some("success".into()),
                bold: Some(true),
                ..StyleSpec::default()
            },
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommandSuggestions {
    pub enabled: bool,
    pub max_rows: u16,
    pub empty_text: String,
    pub hints: Vec<SuggestionHint>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestionHint {
    pub action: String,
    pub label: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CommandSuggestionOverrides {
    enabled: Option<bool>,
    max_rows: Option<u16>,
    empty_text: Option<String>,
    hints: Option<Vec<SuggestionHint>>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(deny_unknown_fields)]
pub struct ToolRenderer {
    pub label: Option<String>,
    pub title: Option<Template>,
    #[serde(default)]
    pub output: ToolOutput,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutput {
    #[default]
    Plain,
    Markdown,
    Diff,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StatusOverrides {
    left: Option<Vec<String>>,
    center: Option<Vec<String>>,
    right: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelOverrides {
    empty_transcript: Option<Template>,
    composer_placeholder: Option<Template>,
    composer: Option<Template>,
    composer_normal: Option<Template>,
    streaming: Option<Template>,
    window_title: Option<Template>,
    user: Option<String>,
    assistant: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Labels {
    pub empty_transcript: Template,
    pub composer_placeholder: Template,
    pub composer: Template,
    pub composer_normal: Template,
    pub streaming: Template,
    /// The terminal window's title. Empty leaves the title alone.
    pub window_title: Template,
    pub user: String,
    pub assistant: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StatusComponents {
    pub left: Vec<String>,
    pub center: Vec<String>,
    pub right: Vec<String>,
}

impl From<Overrides> for Presentation {
    fn from(overrides: Overrides) -> Self {
        let mut result = Self::default();
        if let Some(value) = overrides.density {
            result.density = value;
        }
        if let Some(value) = overrides.edge_padding {
            result.edge_padding = value;
        }
        if let Some(value) = overrides.tool_preview {
            result.tool_preview = value;
        }
        if let Some(value) = overrides.edit_preview {
            result.edit_preview = value;
        }
        if let Some(value) = overrides.collapsed_marker {
            result.collapsed_marker = value;
        }
        if let Some(value) = overrides.expanded_marker {
            result.expanded_marker = value;
        }
        if let Some(value) = overrides.inspector {
            result.inspector = value;
        }
        if let Some(slots) = overrides.slots {
            result.slots = slots;
        }
        if let Some(header) = overrides.header {
            result.header = header;
        }
        if let Some(status) = overrides.status {
            let defaults = result.status;
            result.status = StatusComponents {
                left: status.left.unwrap_or(defaults.left),
                center: status.center.unwrap_or(defaults.center),
                right: status.right.unwrap_or(defaults.right),
            };
        }
        if let Some(components) = overrides.components {
            result.components.extend(components);
        }
        if let Some(title) = overrides.tool_title {
            result.tool_title = title;
        }
        if let Some(renderers) = overrides.renderers {
            result.renderers.extend(renderers);
        }
        if let Some(labels) = overrides.labels {
            let defaults = result.labels;
            result.labels = Labels {
                empty_transcript: labels.empty_transcript.unwrap_or(defaults.empty_transcript),
                composer_placeholder: labels
                    .composer_placeholder
                    .unwrap_or(defaults.composer_placeholder),
                composer: labels.composer.unwrap_or(defaults.composer),
                composer_normal: labels.composer_normal.unwrap_or(defaults.composer_normal),
                streaming: labels.streaming.unwrap_or(defaults.streaming),
                window_title: labels.window_title.unwrap_or(defaults.window_title),
                user: labels.user.unwrap_or(defaults.user),
                assistant: labels.assistant.unwrap_or(defaults.assistant),
            };
        }
        if let Some(markdown) = overrides.markdown {
            result.markdown = markdown;
        }
        if let Some(welcome) = overrides.welcome {
            let defaults = result.welcome;
            result.welcome = Welcome {
                enabled: welcome.enabled.unwrap_or(defaults.enabled),
                width: welcome.width.unwrap_or(defaults.width),
                header: welcome.header.unwrap_or(defaults.header),
                commands: welcome.commands.unwrap_or(defaults.commands),
                descriptions: welcome.descriptions.unwrap_or(defaults.descriptions),
                command_style: welcome.command_style.unwrap_or(defaults.command_style),
            };
        }
        if let Some(composer) = overrides.composer {
            let defaults = result.composer;
            result.composer = ComposerPresentation {
                focus_rail: composer.focus_rail.unwrap_or(defaults.focus_rail),
                rail_style: composer.rail_style.unwrap_or(defaults.rail_style),
            };
        }
        if let Some(reasoning) = overrides.reasoning {
            result.reasoning = reasoning;
        }
        if let Some(todo) = overrides.todo {
            let defaults = result.todo;
            result.todo = TodoRows {
                pending: todo.pending.unwrap_or(defaults.pending),
                in_progress: todo.in_progress.unwrap_or(defaults.in_progress),
                done: todo.done.unwrap_or(defaults.done),
            };
        }
        if let Some(user_message) = overrides.user_message {
            result.user_message = user_message;
        }
        if let Some(clipboard_toast) = overrides.clipboard_toast {
            result.clipboard_toast = clipboard_toast;
        }
        if let Some(suggestions) = overrides.command_suggestions {
            let defaults = result.command_suggestions;
            result.command_suggestions = CommandSuggestions {
                enabled: suggestions.enabled.unwrap_or(defaults.enabled),
                max_rows: suggestions.max_rows.unwrap_or(defaults.max_rows),
                empty_text: suggestions.empty_text.unwrap_or(defaults.empty_text),
                hints: suggestions.hints.unwrap_or(defaults.hints),
            };
        }
        result
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Slot {
    Header,
    Transcript,
    Composer,
    Status,
    Hints,
}

impl Slot {
    pub const COUNT: usize = 5;

    pub const fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Component {
    pub text: Template,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<Condition>,
    #[serde(default)]
    pub style: TextStyle,
    #[serde(default)]
    pub min_height: u16,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    #[default]
    Muted,
    Heading,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    Standard,
    Spacious,
}
