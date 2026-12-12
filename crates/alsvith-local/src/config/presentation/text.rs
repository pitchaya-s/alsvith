use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct StyleSpec {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreground: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub background: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub italic: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub underline: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dim: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strikethrough: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reverse: Option<bool>,
}

impl StyleSpec {
    pub(super) fn validate(&self) -> Result<()> {
        for (field, color) in [
            ("foreground", &self.foreground),
            ("background", &self.background),
        ] {
            if let Some(color) = color {
                ensure!(valid_color(color), "invalid {field} color {color:?}");
            }
        }
        Ok(())
    }
}

fn valid_color(color: &str) -> bool {
    matches!(
        color,
        "accent"
            | "muted"
            | "warning"
            | "success"
            | "danger"
            | "surface"
            | "surface_text"
            | "panel"
            | "panel_text"
            | "selection"
            | "selection_text"
    ) || valid_literal_color(color)
}

pub(in crate::config) fn valid_literal_color(color: &str) -> bool {
    matches!(
        color,
        "default"
            | "black"
            | "red"
            | "green"
            | "yellow"
            | "blue"
            | "magenta"
            | "cyan"
            | "gray"
            | "dark_gray"
            | "light_red"
            | "light_green"
            | "light_yellow"
            | "light_blue"
            | "light_magenta"
            | "light_cyan"
            | "white"
    ) || color
        .strip_prefix('#')
        .is_some_and(|rgb| rgb.len() == 6 && rgb.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct BlockSize {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub columns: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indent: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_spacing: Option<u8>,
}

impl BlockSize {
    pub fn with(self, override_size: Self) -> Self {
        Self {
            columns: override_size.columns.or(self.columns),
            indent: override_size.indent.or(self.indent),
            before: override_size.before.or(self.before),
            after: override_size.after.or(self.after),
            line_spacing: override_size.line_spacing.or(self.line_spacing),
        }
    }

    pub(super) fn validate(self) -> Result<()> {
        ensure!(
            self.columns.is_none_or(|width| (1..=512).contains(&width)),
            "size.columns must be from 1 to 512"
        );
        ensure!(
            self.indent.unwrap_or(0) <= 32,
            "size.indent must be at most 32 columns"
        );
        ensure!(
            self.before.unwrap_or(0) <= 8 && self.after.unwrap_or(0) <= 8,
            "size.before and size.after must be at most eight rows"
        );
        ensure!(
            self.line_spacing.unwrap_or(0) <= 4,
            "size.line_spacing must be at most four rows"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct BlockFormat {
    pub style: StyleSpec,
    pub size: BlockSize,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Reasoning {
    pub enabled: bool,
    pub expanded: bool,
    pub label: String,
    pub style: StyleSpec,
}

impl Default for Reasoning {
    fn default() -> Self {
        Self {
            enabled: true,
            expanded: false,
            label: "Reasoning summary".into(),
            style: StyleSpec {
                foreground: Some("muted".into()),
                ..StyleSpec::default()
            },
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Marker {
    pub text: String,
    pub style: StyleSpec,
}

impl Marker {
    pub(super) fn validate(&self) -> Result<()> {
        validate_marker(&self.text)?;
        self.style.validate()
    }
}

/// How the rows of the model's to-do list look, by the state of the item.
#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(deny_unknown_fields)]
pub struct TodoRows {
    pub pending: TodoRow,
    pub in_progress: TodoRow,
    pub done: TodoRow,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct TodoRow {
    pub marker: Marker,
    pub style: StyleSpec,
}

impl TodoRows {
    pub(super) fn validate(&self) -> Result<()> {
        for row in [&self.pending, &self.in_progress, &self.done] {
            row.marker.validate()?;
            row.style.validate()?;
        }
        Ok(())
    }
}

pub(super) fn validate_marker(text: &str) -> Result<()> {
    ensure!(
        text.chars().count() <= 12 && !text.chars().any(crate::tools::unsafe_display_character),
        "a marker must be a single line of up to 12 characters"
    );
    Ok(())
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct UserMessage {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub rail: Marker,
    pub label_style: StyleSpec,
    pub markdown: bool,
}

impl UserMessage {
    pub(super) fn validate(&self) -> Result<()> {
        self.style.validate()?;
        self.size.validate()?;
        self.rail.validate()?;
        self.label_style.validate()
    }
}
