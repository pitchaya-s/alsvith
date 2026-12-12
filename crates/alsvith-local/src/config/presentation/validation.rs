use std::collections::BTreeSet;

use anyhow::{Context, Result, ensure};

use crate::config::{ui::SUGGESTION_ACTIONS, validate_id};

use super::{Presentation, Slot, template::Scope};

impl Presentation {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.edge_padding <= 8,
            "ui.presentation.edge_padding must be 0–8 columns"
        );
        ensure!(
            self.tool_preview <= 12,
            "ui.presentation.tool_preview must be 0–12 rows"
        );
        ensure!(
            self.edit_preview <= 12,
            "ui.presentation.edit_preview must be 0–12 rows"
        );
        for marker in [&self.collapsed_marker, &self.expanded_marker] {
            ensure!(
                marker.chars().count() <= 8 && !marker.chars().any(char::is_control),
                "disclosure markers must fit on one line in up to eight characters"
            );
        }
        self.markdown
            .validate()
            .context("ui.presentation.markdown")?;
        let welcome = &self.welcome;
        ensure!(
            (32..=240).contains(&welcome.width),
            "ui.presentation.welcome.width must be 32–240 columns"
        );
        ensure!(
            welcome.commands.len() <= 8,
            "ui.presentation.welcome.commands supports up to eight commands"
        );
        for (name, text) in &welcome.descriptions {
            validate_id(name).context("ui.presentation.welcome.descriptions")?;
            ensure!(
                text.chars().count() <= 80 && !text.chars().any(char::is_control),
                "welcome descriptions must be one line of up to 80 characters"
            );
        }
        let mut shortcuts = BTreeSet::new();
        for name in &welcome.commands {
            validate_id(name).context("ui.presentation.welcome.commands")?;
            ensure!(shortcuts.insert(name), "duplicate welcome command {name:?}");
        }
        welcome
            .command_style
            .validate()
            .context("ui.presentation.welcome.command_style")?;
        self.composer
            .rail_style
            .validate()
            .context("ui.presentation.composer.rail_style")?;
        self.user_message
            .validate()
            .context("ui.presentation.user_message")?;
        let reasoning = &self.reasoning;
        ensure!(
            !reasoning.label.trim().is_empty()
                && reasoning.label.len() <= 80
                && !reasoning.label.chars().any(char::is_control),
            "ui.presentation.reasoning.label must be a single line of 1 to 80 bytes"
        );
        reasoning
            .style
            .validate()
            .context("ui.presentation.reasoning.style")?;
        self.todo.validate().context("ui.presentation.todo")?;
        let toast = &self.clipboard_toast;
        ensure!(
            !toast.text.trim().is_empty()
                && toast.text.len() <= 80
                && !toast.text.chars().any(char::is_control),
            "ui.presentation.clipboard_toast.text must be a single line of 1 to 80 bytes"
        );
        ensure!(
            (100..=10_000).contains(&toast.duration_ms),
            "ui.presentation.clipboard_toast.duration_ms must be from 100 to 10000"
        );
        toast
            .style
            .validate()
            .context("ui.presentation.clipboard_toast.style")?;
        let suggestions = &self.command_suggestions;
        ensure!(
            (1..=20).contains(&suggestions.max_rows),
            "ui.presentation.command_suggestions.max_rows must be from 1 to 20"
        );
        ensure!(
            suggestions.empty_text.len() <= 160
                && !suggestions.empty_text.chars().any(char::is_control),
            "ui.presentation.command_suggestions.empty_text must be a single line of up to 160 bytes"
        );
        ensure!(
            suggestions.hints.len() <= 8,
            "configure at most eight suggestion hints"
        );
        for hint in &suggestions.hints {
            ensure!(
                SUGGESTION_ACTIONS.contains(&hint.action.as_str())
                    || matches!(
                        hint.action.as_str(),
                        "editor.complete_or_focus" | "editor.submit"
                    ),
                "invalid suggestion hint action {:?}",
                hint.action
            );
            ensure!(
                !hint.label.trim().is_empty()
                    && hint.label.len() <= 40
                    && !hint.label.chars().any(char::is_control),
                "invalid suggestion hint label for {:?}",
                hint.action
            );
        }
        let mut seen = [false; Slot::COUNT];
        for &slot in &self.slots {
            ensure!(!seen[slot.index()], "duplicate presentation slot {slot:?}");
            seen[slot.index()] = true;
        }
        ensure!(
            seen[Slot::Transcript.index()] && seen[Slot::Composer.index()],
            "presentation slots must include transcript and composer"
        );
        ensure!(
            self.components.len() <= 64,
            "presentation supports up to 64 components"
        );
        for (name, component) in &self.components {
            validate_id(name)?;
            if let Some(condition) = component.when {
                ensure!(
                    condition.scope() == Scope::Chrome,
                    "invalid condition for component {name:?}"
                );
            }
            component
                .text
                .validate(Scope::Chrome)
                .with_context(|| format!("presentation component {name:?}"))?;
        }
        for (slot, components) in [
            ("inspector", &self.inspector),
            ("header", &self.header),
            ("welcome.header", &self.welcome.header),
            ("status.left", &self.status.left),
            ("status.center", &self.status.center),
            ("status.right", &self.status.right),
        ] {
            ensure!(
                components.len() <= 8,
                "presentation {slot} supports up to 8 components"
            );
            for name in components {
                ensure!(
                    self.components.contains_key(name),
                    "presentation {slot} references unknown component {name:?}"
                );
            }
        }
        let labels = &self.labels;
        ensure!(
            [&labels.user, &labels.assistant]
                .iter()
                .all(|label| label.len() <= 80 && !label.chars().any(char::is_control)),
            "invalid transcript role label"
        );
        for (name, template) in [
            ("empty_transcript", &labels.empty_transcript),
            ("composer_placeholder", &labels.composer_placeholder),
            ("composer", &labels.composer),
            ("composer_normal", &labels.composer_normal),
            ("streaming", &labels.streaming),
            ("window_title", &labels.window_title),
        ] {
            template
                .validate(Scope::Chrome)
                .with_context(|| format!("presentation label {name:?}"))?;
        }
        ensure!(
            !self.tool_title.source().trim().is_empty(),
            "presentation tool_title must contain text"
        );
        self.tool_title
            .validate(Scope::Tool)
            .context("presentation tool_title")?;
        ensure!(
            self.renderers.len() <= 128,
            "configure at most 128 tool renderers"
        );
        for (name, renderer) in &self.renderers {
            validate_id(name)?;
            if let Some(label) = &renderer.label {
                ensure!(
                    !label.trim().is_empty()
                        && label.len() <= 96
                        && !label.chars().any(char::is_control),
                    "invalid tool label for {name:?}"
                );
            }
            if let Some(title) = &renderer.title {
                title
                    .validate(Scope::Tool)
                    .with_context(|| format!("tool renderer {name:?}"))?;
            }
        }
        Ok(())
    }
}
