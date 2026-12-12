//! Named visual preferences. Only presentation fields can change at display switch time.
use std::{collections::BTreeMap, path::Path};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{
    PickerPlacement, Settings, Ui,
    presentation::{Density, Slot},
    validate_id,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Displays {
    pub default: Option<String>,
    pub agents: BTreeMap<String, String>,
    pub workspaces: BTreeMap<String, String>,
    pub presets: BTreeMap<String, DisplayPreset>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryMode {
    Hidden,
    #[default]
    Collapsed,
    Expanded,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct DisplayPreset {
    pub label: Option<String>,
    pub theme: Option<String>,
    pub layout: Option<String>,
    pub density: Option<Density>,
    pub reading_width: Option<u16>,
    pub composer_lines: Option<u16>,
    pub placement: Option<PickerPlacement>,
    pub slots: Option<Vec<Slot>>,
    pub reasoning: Option<SummaryMode>,
    pub markdown: Option<bool>,
    pub line_numbers: Option<bool>,
    pub tool_preview: Option<u16>,
    pub left: Option<Vec<String>>,
    pub center: Option<Vec<String>>,
    pub right: Option<Vec<String>>,
}

impl Displays {
    pub fn selected(&self, workspace: Option<&str>, agent: &str) -> Option<&str> {
        workspace
            .and_then(|path| self.workspaces.get(path))
            .or_else(|| self.agents.get(agent))
            .or(self.default.as_ref())
            .map(String::as_str)
    }

    pub(super) fn validate(&self, settings: &Settings) -> Result<()> {
        ensure!(
            self.presets.len() <= 64,
            "ui.displays supports up to 64 presets"
        );
        for agent in self.agents.keys() {
            ensure!(
                settings.agents.contains_key(agent),
                "unknown ui.displays agent {agent:?}"
            );
        }
        for path in self.workspaces.keys() {
            ensure!(
                Path::new(path).is_absolute() && !path.chars().any(char::is_control),
                "ui.displays.workspaces needs an absolute path, got {path:?}"
            );
        }
        for name in self
            .default
            .iter()
            .chain(self.agents.values())
            .chain(self.workspaces.values())
        {
            ensure!(
                self.presets.contains_key(name),
                "unknown display preset {name:?}"
            );
        }
        for (name, preset) in &self.presets {
            validate_id(name)?;
            preset
                .validate(settings)
                .with_context(|| format!("ui.displays.presets.{name}"))?;
        }
        Ok(())
    }
}

impl DisplayPreset {
    fn validate(&self, settings: &Settings) -> Result<()> {
        ensure!(
            self.label.as_ref().is_none_or(|s| !s.trim().is_empty()
                && s.chars().count() <= 80
                && !s.chars().any(char::is_control)),
            "label needs 1 to 80 characters on one line"
        );
        let ui = self.apply(&settings.ui);
        ensure!(
            settings.has_theme(&ui.theme),
            "unknown UI theme {}",
            ui.theme
        );
        ensure!(ui.has_layout(&ui.layout), "unknown layout {}", ui.layout);
        ui.validate_dimensions()?;
        ui.status.validate()?;
        ui.presentation.validate()
    }

    pub fn apply(&self, base: &Ui) -> Ui {
        let mut ui = base.clone();
        let p = &mut ui.presentation;
        if let Some(value) = &self.theme {
            ui.theme.clone_from(value);
        }
        if let Some(value) = &self.layout {
            ui.layout.clone_from(value);
        }
        if let Some(value) = self.reading_width {
            ui.reading_width = Some(value);
        }
        if let Some(value) = self.composer_lines {
            ui.composer_lines = value;
        }
        if let Some(value) = self.placement {
            ui.picker.placement = value;
        }
        if let Some(value) = &self.slots {
            p.slots.clone_from(value);
        }
        if let Some(value) = self.density {
            p.density = value;
        }
        if let Some(value) = self.tool_preview {
            p.tool_preview = value;
        }
        if let Some(value) = self.markdown {
            p.markdown.enabled = value;
        }
        if let Some(value) = self.line_numbers {
            p.markdown.code_blocks.line_numbers = value;
        }
        if let Some(mode) = &self.reasoning {
            p.reasoning.enabled = !matches!(mode, SummaryMode::Hidden);
            p.reasoning.expanded = matches!(mode, SummaryMode::Expanded);
        }
        for (value, group) in [
            (&self.left, &mut ui.status.left),
            (&self.center, &mut ui.status.center),
            (&self.right, &mut ui.status.right),
        ] {
            if let Some(value) = value {
                group.clone_from(value);
            }
        }
        ui
    }
}

impl Ui {
    pub(super) fn validate_dimensions(&self) -> Result<()> {
        ensure!(
            self.reading_width
                .is_none_or(|width| (40..=240).contains(&width)),
            "ui.reading_width must be 40–240 columns or alsvith.null"
        );
        ensure!(
            (2..=12).contains(&self.composer_lines),
            "ui.composer_lines must be 2–12 rows"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_wins_over_agent_and_unmatched_scopes_use_default() {
        let displays = Displays {
            default: Some("trace".into()),
            agents: BTreeMap::from([("builder".into(), "reading".into())]),
            workspaces: BTreeMap::from([("/project".into(), "workbench".into())]),
            ..Default::default()
        };
        assert_eq!(
            displays.selected(Some("/project"), "builder"),
            Some("workbench")
        );
        assert_eq!(
            displays.selected(Some("/project-alt"), "builder"),
            Some("reading")
        );
        assert_eq!(displays.selected(None, "review"), Some("trace"));
    }

    #[test]
    fn inactive_presets_are_checked_and_cannot_replace_execution_settings() {
        let mut settings = Settings::bundled_defaults().unwrap();
        for invalid in [
            r#"{"layout":"missing"}"#,
            r#"{"theme":"missing"}"#,
            r#"{"left":["missing"]}"#,
            r#"{"slots":["composer"]}"#,
            r#"{"tool_preview":13}"#,
            r#"{"reading_width":25}"#,
            r#"{"composer_lines":0}"#,
        ] {
            let preset: DisplayPreset = serde_json::from_str(invalid).unwrap();
            settings.ui.displays.presets.insert("test".into(), preset);
            let error = settings.ui.displays.validate(&settings).unwrap_err();
            assert!(error.to_string().contains("presets.test"), "{error:#}");
        }
        assert!(serde_json::from_str::<DisplayPreset>(r#"{"shell":{"enabled":true}}"#).is_err());
    }

    #[test]
    fn applying_presets_is_independent_and_keeps_base_customizations() {
        let settings = Settings::bundled_defaults().unwrap();
        let mut base = settings.ui;
        base.theme = "mono".into();
        let trace = base.displays.presets["trace"].apply(&base);
        let reading = base.displays.presets["reading"].apply(&base);
        assert!(trace.presentation.reasoning.expanded);
        assert!(trace.presentation.markdown.code_blocks.line_numbers);
        assert_eq!(reading.theme, "mono");
        assert!(!reading.presentation.reasoning.enabled);
        assert!(!reading.presentation.markdown.code_blocks.line_numbers);
        assert!(base.presentation.reasoning.enabled);
        assert_eq!(base.presentation.tool_preview, 0);
    }
}
