use alsvith_core::ReasoningEffort;
use alsvith_local::engine::Engine;

use crate::tui::picker::{Choice, Selection};

use super::{Controller, Preset};

pub(super) fn choices(engine: &Engine) -> Vec<Choice> {
    std::iter::once(ReasoningEffort::Default)
        .chain(engine.model.effort_levels().iter().copied())
        .map(|level| {
            let detail = match (level.is_default(), level == engine.effort) {
                (true, true) => "Current · use the provider's default",
                (true, false) => "Use the provider's default",
                (false, true) => "Current",
                (false, false) => "",
            };
            Choice {
                primary: level.to_string(),
                detail: detail.into(),
                select: Selection::Effort(level),
            }
        })
        .collect()
}

impl Controller {
    pub(super) fn parse_effort(&mut self, name: &str) {
        match name.parse() {
            Ok(level) => self.select_effort(level),
            Err(error) => self.set_notice(format!("Use /effort to see available levels · {error}")),
        }
    }

    pub(super) fn select_effort(&mut self, level: ReasoningEffort) {
        let preset = Preset::Effort(level);
        if !self.preset_idle(preset) {
            return;
        }
        let mut options = self.session().options.clone();
        options.effort = Some(level);
        self.load_preset(preset, options);
    }
}
