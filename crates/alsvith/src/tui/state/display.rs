use alsvith_local::{config::Ui, engine::Engine};
use std::sync::Arc;

use super::Session;

/// Resolve only when the configuration, agent or temporary selection changes.
pub(super) fn resolve(engine: &Engine, temporary: Option<&str>) -> Arc<Ui> {
    let base = &engine.config.settings.ui;
    let name = temporary.or_else(|| {
        base.displays
            .selected(engine.workspace.as_deref(), engine.agent_name())
    });
    Arc::new(
        name.and_then(|name| base.displays.presets.get(name))
            .map_or_else(|| base.clone(), |preset| preset.apply(base)),
    )
}

impl Session {
    pub(crate) fn configured_display(&self) -> Option<&str> {
        self.engine
            .config
            .settings
            .ui
            .displays
            .selected(self.engine.workspace.as_deref(), self.engine.agent_name())
    }

    pub(crate) fn display_name(&self) -> Option<&str> {
        self.display_override
            .as_deref()
            .or_else(|| self.configured_display())
    }

    pub(crate) fn replace_engine(&mut self, engine: Arc<Engine>) {
        self.engine = engine;
        let choice = self.display_override.take().filter(|name| {
            self.engine
                .config
                .settings
                .ui
                .displays
                .presets
                .contains_key(name)
        });
        self.set_display(choice);
    }

    pub(crate) fn set_display(&mut self, name: Option<String>) {
        self.ui = resolve(&self.engine, name.as_deref());
        self.display_override = name;
    }
}
