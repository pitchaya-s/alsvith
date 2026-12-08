use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{ActionArgs, UI_ACTIONS, ui::SUGGESTION_ACTIONS, validate_id};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Keys {
    pub global: BTreeMap<String, KeyBinding>,
    pub insert: BTreeMap<String, KeyBinding>,
    pub normal: BTreeMap<String, KeyBinding>,
    pub transcript: BTreeMap<String, KeyBinding>,
    pub picker: BTreeMap<String, KeyBinding>,
    pub pickers: BTreeMap<PickerContext, BTreeMap<String, KeyBinding>>,
    pub review: BTreeMap<String, KeyBinding>,
    pub question: BTreeMap<String, KeyBinding>,
    pub plan: BTreeMap<String, KeyBinding>,
    pub organization: BTreeMap<String, KeyBinding>,
    pub detail: BTreeMap<String, KeyBinding>,
    pub suggestions: BTreeMap<String, String>,
    pub submaps: BTreeMap<String, Submap>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Submap {
    pub label: Option<String>,
    pub mode: SubmapMode,
    pub fallback: bool,
    pub bindings: BTreeMap<String, KeyBinding>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum KeyBinding {
    Name(String),
    Configured {
        action: String,
        args: Option<ActionArgs>,
    },
}

impl KeyBinding {
    pub fn action(&self) -> &str {
        match self {
            Self::Name(action) | Self::Configured { action, .. } => action,
        }
    }

    pub fn args(&self) -> Option<&ActionArgs> {
        match self {
            Self::Name(_) => None,
            Self::Configured { args, .. } => args.as_ref(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmapMode {
    #[default]
    Once,
    Sticky,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PickerContext {
    Commands,
    Sessions,
    History,
    Forks,
    Rewinds,
    Timeline,
    Branches,
    Tasks,
    Reviews,
    Grants,
    Edits,
    Checkpoints,
    Questions,
    Plans,
    Queue,
    Providers,
    Models,
    Effort,
    Layouts,
    Profiles,
    Agents,
    Policies,
    Files,
    Workspaces,
    Tools,
    Mcp,
    Skills,
}

impl Keys {
    pub(super) fn action_exists(&self, action: &str) -> bool {
        UI_ACTIONS.contains(&action)
            || action
                .strip_prefix("submap.enter.")
                .is_some_and(|name| self.submaps.contains_key(name))
    }

    pub(super) fn validate(&self, commands: &BTreeSet<&String>) -> Result<()> {
        for (name, map) in &self.submaps {
            validate_id(name)?;
            ensure!(
                map.label.as_ref().is_none_or(|text| {
                    !text.trim().is_empty()
                        && text.len() <= 80
                        && !text.chars().any(char::is_control)
                }),
                "invalid label for submap {name:?}"
            );
        }
        let all = self
            .global
            .iter()
            .chain(&self.insert)
            .chain(&self.normal)
            .chain(&self.transcript)
            .chain(&self.picker)
            .chain(self.pickers.values().flat_map(|map| map.iter()))
            .chain(self.submaps.values().flat_map(|map| &map.bindings));
        for (chord, binding) in all {
            let action = binding.action();
            let valid_command = action
                .strip_prefix("command.")
                .is_some_and(|id| commands.iter().any(|name| name.as_str() == id));
            ensure!(
                valid_chord(chord),
                "unsupported or reserved keybinding {chord:?}"
            );
            ensure!(
                action == "none" || self.action_exists(action) || valid_command,
                "keybinding {chord:?} points to an unavailable action {action:?}"
            );
            if let Some(args) = binding.args() {
                args.validate(action)
                    .with_context(|| format!("keybinding {chord:?}"))?;
            }
        }
        for (chord, action) in &self.suggestions {
            ensure!(
                valid_chord(chord),
                "unsupported or reserved suggestion keybinding {chord:?}"
            );
            ensure!(
                action == "none" || SUGGESTION_ACTIONS.contains(&action.as_str()),
                "invalid suggestion key action {action:?} for {chord:?}"
            );
        }
        validate_view_keys("review", &self.review)?;
        validate_view_keys("question", &self.question)?;
        validate_view_keys("plan", &self.plan)?;
        validate_view_keys("organization", &self.organization)?;
        validate_view_keys("detail", &self.detail)?;
        Ok(())
    }
}

fn validate_view_keys(scope: &str, bindings: &BTreeMap<String, KeyBinding>) -> Result<()> {
    for (chord, binding) in bindings {
        let action = binding.action();
        let decision = matches!(
            action,
            "review.approve"
                | "review.remember"
                | "review.decline"
                | "question.accept"
                | "question.skip"
                | "plan.apply"
                | "plan.discard"
                | "plan.submit_revision"
                | "organization.save"
        );
        ensure!(
            valid_chord(chord),
            "unsupported or reserved keybinding {chord:?} in ui.keys.{scope}"
        );
        ensure!(
            matches!(action, "none" | "view.scroll" | "view.dismiss")
                || (scope == "review"
                    && matches!(
                        action,
                        "review.approve" | "review.remember" | "review.decline"
                    ))
                || (scope == "question"
                    && matches!(
                        action,
                        "question.move"
                            | "question.scroll"
                            | "question.accept"
                            | "question.skip"
                            | "question.previous"
                            | "question.toggle"
                            | "question.mode"
                            | "question.newline"
                    ))
                || (scope == "plan"
                    && matches!(
                        action,
                        "plan.apply"
                            | "plan.discard"
                            | "plan.revise"
                            | "plan.submit_revision"
                            | "editor.newline"
                            | "editor.undo"
                            | "editor.redo"
                    ))
                || (scope == "organization"
                    && matches!(
                        action,
                        "organization.save"
                            | "organization.next"
                            | "organization.previous"
                            | "organization.toggle_archive"
                    ))
                || (matches!(scope, "detail" | "plan") && action == "panel.focus"),
            "keybinding {chord:?} in ui.keys.{scope} points to an unavailable action {action:?}"
        );
        let key = chord.rsplit('+').next().unwrap_or(chord);
        ensure!(
            !decision || !matches!(key, "wheelup" | "wheeldown" | "rightclick"),
            "{action} requires a keypress in ui.keys.{scope}"
        );
        if let Some(args) = binding.args() {
            args.validate(action)
                .with_context(|| format!("keybinding {chord:?} in ui.keys.{scope}"))?;
        }
    }
    Ok(())
}

fn valid_chord(chord: &str) -> bool {
    if matches!(chord, "ctrl+c" | "ctrl+d") {
        return false;
    }
    let (modifiers, key) = chord.rsplit_once('+').unwrap_or(("", chord));
    let supported_key = matches!(
        key,
        "f1" | "f2"
            | "f3"
            | "f4"
            | "f5"
            | "f6"
            | "f7"
            | "f8"
            | "f9"
            | "f10"
            | "f11"
            | "f12"
            | "space"
            | "enter"
            | "tab"
            | "escape"
            | "left"
            | "right"
            | "up"
            | "down"
            | "home"
            | "end"
            | "pageup"
            | "pagedown"
            | "wheelup"
            | "wheeldown"
            | "rightclick"
            | "backspace"
            | "delete"
    ) || (key.chars().count() == 1
        && key
            .chars()
            .all(|ch| !ch.is_control() && !ch.is_whitespace() && !ch.is_ascii_uppercase()));
    supported_key
        && match modifiers {
            "" => !chord.starts_with('+'),
            "ctrl" | "alt" | "shift" | "ctrl+alt" | "ctrl+shift" | "alt+shift"
            | "ctrl+alt+shift" => true,
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_nested_submap_references_and_reserves_control_keys() -> Result<()> {
        let mut keys: Keys = crate::config::read_lua(
            r#"return {
  global = {
    ["ctrl+k"] = "submap.enter.main",
  },
  submaps = {
    main = {
      mode = "sticky",
      bindings = {
        n = "submap.enter.nav",
      },
    },
    nav = {
      bindings = {
        c = "context.open",
        escape = "submap.reset",
      },
    },
  },
}"#,
            "test keymaps",
        )?;
        keys.validate(&BTreeSet::new())?;
        keys.submaps.remove("nav");
        let error = keys.validate(&BTreeSet::new()).unwrap_err();
        assert!(error.to_string().contains("submap.enter.nav"));
        keys.submaps.get_mut("main").unwrap().bindings.clear();
        keys.submaps
            .get_mut("main")
            .unwrap()
            .bindings
            .insert("ctrl+c".into(), KeyBinding::Name("context.open".into()));
        assert!(
            keys.validate(&BTreeSet::new())
                .unwrap_err()
                .to_string()
                .contains("reserved")
        );
        Ok(())
    }
}
