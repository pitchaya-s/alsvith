use alsvith_local::config::BUILTIN_LAYOUTS;

use super::Controller;
use crate::{
    safe_text,
    tui::picker::{Choice, Selection},
};

impl Controller {
    pub(super) fn layout_choices(&self) -> Vec<Choice> {
        let session = self.session();
        let ui = &session.engine.config.settings.ui;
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
                            String::new()
                        },
                        select: Selection::Layout(Some(name.into())),
                    }),
            )
            .collect()
    }

    pub(super) fn select_layout(&mut self, name: Option<String>) {
        let session = self.session_mut();
        if let Some(name) = &name
            && !session.engine.config.settings.ui.has_layout(name)
        {
            self.set_notice(format!(
                "Unknown layout {}. Open /layout to choose one.",
                safe_text(name)
            ));
            return;
        }
        session.layout_override = name;
    }
}
