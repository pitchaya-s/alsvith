use std::collections::BTreeSet;

use alsvith_local::config::{BUILTIN_LAYOUTS, BUILTIN_THEMES};

use super::{Controller, Page};
use crate::{
    safe_text,
    tui::picker::{Choice, Selection},
};

impl Controller {
    pub(super) fn display_choices(&self) -> Vec<Choice> {
        let session = self.session();
        let reset = Choice {
            primary: "From configuration".into(),
            detail: format!(
                "Use {} from Lua",
                session.configured_display().unwrap_or("base settings")
            ),
            select: Selection::Display(None),
        };
        std::iter::once(reset)
            .chain(session.ui.displays.presets.iter().map(|(name, preset)| {
                let label = preset.label.as_deref().unwrap_or("Custom display");
                Choice {
                    primary: name.clone(),
                    detail: if session.display_name() == Some(name) {
                        format!("Selected · {label}")
                    } else {
                        label.into()
                    },
                    select: Selection::Display(Some(name.clone())),
                }
            }))
            .collect()
    }

    pub(super) fn select_display(&mut self, name: Option<String>) {
        if let Some(name) = &name
            && !self.session().ui.displays.presets.contains_key(name)
        {
            self.set_notice(format!(
                "Unknown display {}. Open /display to choose one.",
                safe_text(name)
            ));
            return;
        }
        let session = self.session_mut();
        session.set_display(name);
        session.layout_override = None;
        if session.task.is_none() && session.resume_blocker.is_none() {
            session.notice = format!("Display · {}", session.display_name().unwrap_or("base"));
        }
    }

    pub(super) fn layout_choices(&self) -> Vec<Choice> {
        let session = self.session();
        let ui = &session.ui;
        let selected = session
            .layout_override
            .as_deref()
            .filter(|name| ui.has_layout(name));
        let reset = Choice {
            primary: "From configuration".into(),
            detail: format!("Use {} from Lua", ui.layout),
            select: Selection::Layout(None),
        };
        std::iter::once(reset)
            .chain(
                BUILTIN_LAYOUTS
                    .iter()
                    .copied()
                    .chain(ui.layouts.keys().map(String::as_str))
                    .map(|name| Choice {
                        primary: name.into(),
                        detail: if selected.unwrap_or(&ui.layout) == name {
                            "Selected layout".into()
                        } else {
                            match name {
                                "adaptive" => "Conversation with an inspector on wide terminals",
                                "conversation" => "Start screen and full conversation",
                                "compact" => "One-line draft, minimal spacing",
                                "split" => "Conversation with a live inspector",
                                "focus" => "Reading column without header or idle hints",
                                "transcript" => "More history, compact controls",
                                _ => "Custom grid",
                            }
                            .into()
                        },
                        select: Selection::Layout(Some(name.into())),
                    }),
            )
            .collect()
    }

    pub(super) fn select_layout(&mut self, name: Option<String>) {
        let session = self.session_mut();
        if let Some(name) = &name
            && !session.ui.has_layout(name)
        {
            self.set_notice(format!(
                "Unknown layout {}. Open /layout to choose one.",
                safe_text(name)
            ));
            return;
        }
        session.layout_override = name;
    }

    /// Themes in the order `/theme` lists them: the shipped and configured ones, then the
    /// terminal's own colors and none.
    fn theme_names(&self) -> Vec<&str> {
        let settings = &self.session().engine.config.settings;
        let mut seen = BTreeSet::new();
        settings
            .themes
            .keys()
            .map(String::as_str)
            .chain(BUILTIN_THEMES.iter().copied())
            .filter(|name| seen.insert(*name))
            .collect()
    }

    pub(super) fn theme_choices(&self) -> Vec<Choice> {
        let current = self.chosen_theme();
        let reset = Choice {
            primary: "From configuration".into(),
            detail: format!("Use {} from Lua", self.session().ui.theme),
            select: Selection::Theme(None),
        };
        let themes = self.theme_names().into_iter().map(|name| {
            let label = match name {
                "default" => "Your terminal's own colors",
                "mono" => "No colors",
                _ => self
                    .session()
                    .engine
                    .config
                    .settings
                    .themes
                    .get(name)
                    .and_then(|theme| theme.label.as_deref())
                    .unwrap_or(""),
            };
            Choice {
                primary: name.into(),
                detail: if name == current {
                    format!("Selected · {label}")
                } else {
                    label.into()
                },
                select: Selection::Theme(Some(name.into())),
            }
        });
        std::iter::once(reset).chain(themes).collect()
    }

    pub(super) fn select_theme(&mut self, name: Option<String>) {
        if let Some(name) = &name
            && !self.session().engine.config.settings.has_theme(name)
        {
            self.set_notice(format!(
                "Unknown theme {}. Open /theme to choose one.",
                safe_text(name)
            ));
            return;
        }
        self.theme_override = name;
    }

    /// The theme chosen for this run, or the configured one.
    fn chosen_theme(&self) -> &str {
        let settings = &self.session().engine.config.settings;
        self.theme_override
            .as_deref()
            .filter(|name| settings.has_theme(name))
            .unwrap_or(&self.session().ui.theme)
    }

    /// The theme to paint with. While `/theme` is open, the highlighted theme shows at once.
    pub(super) fn painted_theme(&self) -> &str {
        let previewed = match self.page.as_ref().filter(|_| self.modal.is_none()) {
            Some(Page::Pick(picker)) => match picker.chosen().map(|choice| &choice.select) {
                Some(Selection::Theme(Some(name))) => Some(name.as_str()),
                Some(Selection::Theme(None)) => Some(self.session().ui.theme.as_str()),
                _ => None,
            },
            _ => None,
        };
        previewed
            .filter(|name| self.session().engine.config.settings.has_theme(name))
            .unwrap_or_else(|| self.chosen_theme())
    }
}
