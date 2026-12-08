use alsvith_local::config::{KeyBinding, Settings, Submap, SubmapMode};

use crate::tui::keys::display_chord;

use super::Controller;

const MAX_SUBMAP_DEPTH: usize = 8;

impl Controller {
    fn submap(&self) -> Option<(&str, &Submap)> {
        let name = self.submaps.last()?;
        self.session()
            .engine
            .config
            .settings
            .ui
            .keys
            .submaps
            .get(name)
            .map(|map| (name.as_str(), map))
    }

    pub(super) fn submap_label(&self) -> Option<&str> {
        self.submap()
            .map(|(name, map)| map.label.as_deref().unwrap_or(name))
    }

    pub(super) fn enter_submap(&mut self, name: &str) {
        if self.submaps.last().is_some_and(|current| current == name) {
            return;
        }
        if self.submaps.len() >= MAX_SUBMAP_DEPTH {
            self.set_notice("Reached the key submap nesting limit".into());
        } else if self
            .session()
            .engine
            .config
            .settings
            .ui
            .keys
            .submaps
            .contains_key(name)
        {
            self.submaps.push(name.to_owned());
        }
    }

    pub(super) fn leave_submap(&mut self) -> bool {
        self.submaps.pop().is_some()
    }

    pub(super) fn submap_binding(&mut self, chord: Option<&str>, escape: bool) -> Option<bool> {
        let (_, map) = self.submap()?;
        let action = chord.and_then(|key| map.bindings.get(key).cloned());
        match action {
            Some(binding) if binding.action() == "none" => Some(false),
            Some(binding) => {
                if !binding.action().starts_with("submap.") {
                    self.consume_once_submaps();
                }
                Some(self.action(binding.action(), binding.args(), ""))
            }
            None if escape => {
                self.leave_submap();
                Some(false)
            }
            None if !map.fallback => Some(false),
            None => None,
        }
    }

    fn consume_once_submaps(&mut self) {
        while self
            .submap()
            .is_some_and(|(_, map)| map.mode == SubmapMode::Once)
        {
            self.leave_submap();
        }
    }

    pub(super) fn submap_hint(&self) -> Option<String> {
        let (name, map) = self.submap()?;
        let settings = &self.session().engine.config.settings;
        let mut hints = vec![map.label.as_deref().unwrap_or(name).to_owned()];
        if !map.bindings.contains_key("escape") {
            hints.push("Esc back".into());
        }
        hints.extend(
            map.bindings
                .iter()
                .filter(|(_, binding)| binding.action() != "none")
                .map(|(key, action)| {
                    format!(
                        "{} {}",
                        display_chord(key),
                        describe_action(settings, action)
                    )
                }),
        );
        Some(hints.join(" · "))
    }
}

fn describe_action<'a>(settings: &'a Settings, binding: &'a KeyBinding) -> &'a str {
    let action = binding.action();
    if let Some(name) = action.strip_prefix("submap.enter.") {
        return settings
            .ui
            .keys
            .submaps
            .get(name)
            .and_then(|map| map.label.as_deref())
            .unwrap_or(name);
    }
    match action {
        "submap.leave" => "back",
        "submap.reset" => "exit submaps",
        action => settings
            .ui
            .actions
            .values()
            .find(|item| {
                item.enabled && item.action == action && binding.args() == item.args.as_ref()
            })
            .map_or_else(
                || action.strip_prefix("command.").unwrap_or(action),
                |item| item.label.as_str(),
            ),
    }
}
