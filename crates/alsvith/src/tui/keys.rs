use alsvith_local::config::{ActionArgs, KeyBinding, Keys, PickerContext};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Focus {
    Editor,
    Transcript,
}

pub(super) fn binding<'a>(
    chord: &str,
    keys: &'a Keys,
    focus: Focus,
    normal: bool,
) -> Option<&'a KeyBinding> {
    mode_keys(keys, focus, normal)
        .get(chord)
        .or_else(|| keys.global.get(chord))
        .filter(|binding| binding.action() != "none")
}

pub(super) fn key_for(keys: &Keys, focus: Focus, normal: bool, action: &str) -> Option<String> {
    let mode = mode_keys(keys, focus, normal);
    key_hint(
        mode.iter()
            .chain(
                keys.global
                    .iter()
                    .filter(|(key, _)| !mode.contains_key(*key)),
            )
            .map(|(key, binding)| (key, binding.action())),
        action,
    )
}

/// The key that runs `action` with exactly these arguments while the composer has focus.
pub(super) fn key_for_command(
    keys: &Keys,
    action: &str,
    args: Option<&ActionArgs>,
) -> Option<String> {
    chord_hint(
        keys.insert
            .iter()
            .chain(
                keys.global
                    .iter()
                    .filter(|(key, _)| !keys.insert.contains_key(*key)),
            )
            .filter(|(_, binding)| binding.action() == action && binding.args() == args)
            .map(|(key, _)| key),
    )
}

pub(super) fn key_in(
    bindings: &BTreeMap<String, KeyBinding>,
    matches: impl Fn(&KeyBinding) -> bool,
) -> Option<String> {
    chord_hint(
        bindings
            .iter()
            .filter(|(_, binding)| matches(binding))
            .map(|(key, _)| key),
    )
}

pub(super) fn picker_binding<'a>(
    chord: &str,
    keys: &'a Keys,
    context: PickerContext,
) -> Option<&'a KeyBinding> {
    keys.pickers
        .get(&context)
        .and_then(|bindings| bindings.get(chord))
        .or_else(|| keys.picker.get(chord))
}

pub(super) fn key_for_picker(
    keys: &Keys,
    context: PickerContext,
    matches: impl Fn(&KeyBinding) -> bool,
) -> Option<String> {
    let overrides = keys.pickers.get(&context);
    if let Some(label) = chord_hint(
        overrides
            .into_iter()
            .flatten()
            .filter(|(_, binding)| matches(binding))
            .map(|(key, _)| key),
    ) {
        return Some(label);
    }
    if picker_binding("enter", keys, context).is_some_and(&matches) {
        return Some(display_chord("enter"));
    }
    chord_hint(
        keys.picker
            .iter()
            .filter(|(key, binding)| {
                matches(binding) && overrides.is_none_or(|bindings| !bindings.contains_key(*key))
            })
            .map(|(key, _)| key),
    )
}

pub(super) fn key_for_suggestions(keys: &Keys, action: &str) -> Option<String> {
    let overrides = &keys.suggestions;
    let is_overridden = |key: &str| overrides.get(key).is_some_and(|value| value != "none");
    key_hint(
        overrides
            .iter()
            .map(|(key, action)| (key, action.as_str()))
            .chain(
                keys.insert
                    .iter()
                    .filter(|(key, _)| !is_overridden(key))
                    .map(|(key, binding)| (key, binding.action())),
            )
            .chain(
                keys.global
                    .iter()
                    .filter(|(key, _)| !keys.insert.contains_key(*key) && !is_overridden(key))
                    .map(|(key, binding)| (key, binding.action())),
            ),
        action,
    )
}

fn key_hint<'a>(
    bindings: impl Iterator<Item = (&'a String, &'a str)>,
    action: &str,
) -> Option<String> {
    chord_hint(
        bindings
            .filter(|(_, binding)| *binding == action)
            .map(|(key, _)| key),
    )
}

fn chord_hint<'a>(keys: impl Iterator<Item = &'a String>) -> Option<String> {
    keys.min_by_key(|key| (key.len(), *key))
        .map(|key| display_chord(key))
}

pub(super) fn display_chord(key: &str) -> String {
    key.split('+')
        .map(|part| match part {
            "ctrl" => "Ctrl".into(),
            "alt" => "Alt".into(),
            "shift" => "Shift".into(),
            "escape" => "Esc".into(),
            "pageup" => "PgUp".into(),
            "pagedown" => "PgDn".into(),
            "wheelup" => "Wheel Up".into(),
            "wheeldown" => "Wheel Down".into(),
            "rightclick" => "Right-click".into(),
            other => {
                let mut out = other.to_owned();
                if let Some(first) = out.get_mut(..1) {
                    first.make_ascii_uppercase();
                }
                out
            }
        })
        .collect::<Vec<_>>()
        .join("+")
}

fn mode_keys(keys: &Keys, focus: Focus, normal: bool) -> &BTreeMap<String, KeyBinding> {
    match (focus, normal) {
        (Focus::Transcript, _) => &keys.transcript,
        (Focus::Editor, true) => &keys.normal,
        (Focus::Editor, false) => &keys.insert,
    }
}

pub(super) fn chord(key: KeyEvent) -> Option<String> {
    let name = match key.code {
        KeyCode::Char(' ') => "space".into(),
        KeyCode::Char(character) => character.to_ascii_lowercase().to_string(),
        KeyCode::Enter => "enter".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::BackTab => "tab".into(),
        KeyCode::Esc => "escape".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::F(number) if (1..=12).contains(&number) => format!("f{number}"),
        _ => return None,
    };
    Some(modified(&name, key.modifiers))
}

/// The chord an editing keymap is asked for. A shifted symbol is named by the symbol alone,
/// because only some terminals report Shift with it.
pub(super) fn editing_chord(mut key: KeyEvent) -> Option<String> {
    if matches!(key.code, KeyCode::Char(character) if !character.is_alphabetic()) {
        key.modifiers.remove(KeyModifiers::SHIFT);
    }
    chord(key)
}

pub(super) fn mouse_chord(mouse: MouseEvent) -> Option<String> {
    let name = match mouse.kind {
        MouseEventKind::ScrollUp => "wheelup",
        MouseEventKind::ScrollDown => "wheeldown",
        MouseEventKind::Down(MouseButton::Right) => "rightclick",
        _ => return None,
    };
    Some(modified(name, mouse.modifiers))
}

fn modified(name: &str, key_modifiers: KeyModifiers) -> String {
    let mut out = String::new();
    if key_modifiers.contains(KeyModifiers::CONTROL) {
        out.push_str("ctrl+");
    }
    if key_modifiers.contains(KeyModifiers::ALT) {
        out.push_str("alt+");
    }
    if key_modifiers.contains(KeyModifiers::SHIFT) {
        out.push_str("shift+");
    }
    out.push_str(name);
    out
}
