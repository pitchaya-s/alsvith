use std::{borrow::Cow, path::PathBuf};

use alsvith_local::engine::PreparedCommand;
use anyhow::{Context, Result, ensure};

use super::{Controller, Page, Preset, Update};
use crate::{
    safe_text,
    tui::{
        entry::Entry,
        keys::Focus,
        picker::{Choice, Selection},
    },
};

impl Controller {
    pub(super) fn fetch_skills(&mut self) {
        let library = self.session().engine.skill_library();
        let request = self.next_request();
        let Some(Page::Pick(picker)) = &mut self.page else {
            return;
        };
        picker.request = request;
        picker.loading = true;
        let updates = self.tx.settled.clone();
        let search = tokio::task::spawn_blocking(move || {
            let choices = library.catalog().map(|catalog| {
                let groups = catalog.groups.into_iter().map(|group| Choice {
                    primary: format!("@{}", group.name),
                    detail: group.label(),
                    select: Selection::SkillGroup {
                        name: group.name,
                        enabled: group.active > 0,
                    },
                });
                let skills = catalog.entries.into_iter().map(|entry| {
                    let source = entry.source.to_string_lossy();
                    let (mut detail, selector) = if entry.matches.is_some() {
                        (format!("Duplicate name · {source}"), source.into_owned())
                    } else {
                        (entry.issue.unwrap_or(entry.description), entry.name.clone())
                    };
                    if !entry.enabled {
                        detail.insert_str(0, "Off · ");
                    }
                    Choice {
                        detail,
                        select: Selection::Skill {
                            selector,
                            path: entry.source,
                            enabled: entry.enabled,
                        },
                        primary: format!("{} · {}", entry.name, entry.origin.label()),
                    }
                });
                groups.chain(skills).collect()
            });
            let _ = updates.send(Update::Choices(request, choices, false));
        });
        picker.track_search(search.abort_handle());
    }

    pub(super) fn prepare_skill(&mut self, selector: &str) {
        let view = self.session_mut();
        let Some(command) =
            view.engine
                .config
                .settings
                .ui
                .actions
                .iter()
                .find_map(|(command, binding)| {
                    (binding.enabled && binding.action == "skill.use").then_some(command)
                })
        else {
            view.notice = "The skill action is disabled in this configuration".into();
            return;
        };
        let selector = if selector.contains(char::is_whitespace) || selector.starts_with('"') {
            serde_json::Value::String(selector.into()).to_string()
        } else {
            selector.to_string()
        };
        view.editor.set(format!("/{command} {selector} "));
        view.focus = Focus::Editor;
    }

    pub(super) fn set_skill_group(&mut self, name: &str, enabled: bool) {
        if !self.preset_idle(Preset::Skills) {
            return;
        }
        let mut options = self.session().options.clone();
        options.skill_overrides.set_group(name, enabled);
        self.load_preset(Preset::Skills, options);
    }

    pub(super) fn set_skill_file(&mut self, path: PathBuf, enabled: bool) {
        if !self.preset_idle(Preset::Skills) {
            return;
        }
        let mut options = self.session().options.clone();
        options.skill_overrides.set_file(path, enabled);
        self.load_preset(Preset::Skills, options);
    }

    pub(super) fn use_skill(&mut self, argument: &str) {
        let prepared = skill_arguments(argument).and_then(|(selector, prompt)| {
            self.session().engine.skill_invocation(&selector, prompt)
        });
        match prepared {
            Ok(command) => self.queue_command(command),
            Err(error) => self.set_notice(safe_text(&format!("Cannot use skill · {error:#}"))),
        }
    }

    pub(super) fn queue_command(&mut self, command: PreparedCommand) {
        if !command.warnings.is_empty() {
            let view = self.session_mut();
            view.follow_latest();
            for warning in command.warnings {
                view.timeline_mut().push(Entry::content(
                    "Skill warning",
                    &safe_text(&warning),
                    false,
                ));
            }
        }
        self.queue_or_start(command.invocation);
    }
}

fn skill_arguments(argument: &str) -> Result<(Cow<'_, str>, &str)> {
    if argument.starts_with('"') {
        let mut input = serde_json::Deserializer::from_str(argument).into_iter::<String>();
        let selector = input
            .next()
            .context("missing skill path")?
            .context("invalid quoted skill path")?;
        let prompt = &argument[input.byte_offset()..];
        ensure!(
            prompt.is_empty() || prompt.starts_with(char::is_whitespace),
            "put a space after the quoted skill path"
        );
        return Ok((Cow::Owned(selector), prompt.trim_start()));
    }
    let (selector, prompt) = argument
        .split_once(char::is_whitespace)
        .unwrap_or((argument, ""));
    Ok((Cow::Borrowed(selector), prompt.trim_start()))
}
