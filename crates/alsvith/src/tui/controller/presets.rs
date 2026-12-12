use std::sync::Arc;

use alsvith_local::{
    engine::{Engine, Options},
    store::SessionPreset,
};
use anyhow::Result;
use uuid::Uuid;

use super::{Controller, McpUpdate, Page, Preset, Update};
use crate::{safe_text, tui::picker::Kind};

impl Controller {
    pub(super) fn load_preset(&mut self, preset: Preset, mut options: Options) {
        let view = self.session();
        let engine = view.engine.clone();
        options.provider = Some(engine.provider_id.clone());
        options.model = Some(engine.model.model_name().to_owned());
        let tx = self.tx.settled.clone();
        let id = view.id;
        let opened = view.opened;
        let expected = view.saved_preset.clone();
        let request = self.start_settings_request();
        if matches!(preset, Preset::Profile) {
            self.set_notice(format!(
                "Loading profile {}",
                options.profile.as_deref().unwrap_or_default()
            ));
        } else if matches!(preset, Preset::Mcp(_)) {
            self.set_notice("Updating MCP connections".into());
        }
        tokio::spawn(async move {
            let result = async {
                let mut replacement = match preset {
                    Preset::Effort(level) => engine.with_effort(level)?,
                    Preset::Tools => {
                        let mut replacement = (*engine).clone();
                        replacement.set_disabled_tools(&options.tool_selection.disabled_tools);
                        replacement
                    }
                    Preset::Skills => {
                        let mut replacement = (*engine).clone();
                        replacement.set_skill_overrides(&options.skill_overrides)?;
                        replacement
                    }
                    Preset::Mcp(_) => {
                        let scope = engine.config.scope.clone();
                        tokio::task::spawn_blocking(move || scope.validate()).await??;
                        let mut replacement = (*engine).clone();
                        if let Some(servers) = &options.session_extensions.mcp {
                            replacement.replace_mcp_settings(servers.clone());
                        }
                        replacement.set_mcp_selections(&options.tool_selection.mcp);
                        replacement
                    }
                    _ => engine.load_preset(&options).await?,
                };
                if opened && preset.saves_preset() {
                    replacement
                        .save_session_preset(
                            id,
                            expected,
                            replacement.session_preset().clone(),
                            preset.requires_empty_queue(),
                        )
                        .await?;
                }
                if let Preset::Mcp(change) = preset {
                    replacement
                        .refresh_mcp(matches!(change, McpUpdate::Reconnect))
                        .await;
                }
                Ok(Arc::new(replacement))
            }
            .await;
            let _ = tx.send(Update::PresetLoaded(request, id, preset, options, result));
        });
    }

    pub(super) fn preset_loaded(
        &mut self,
        id: Uuid,
        preset: Preset,
        options: Options,
        result: Result<Arc<Engine>>,
    ) {
        let update_picker = self.current == id
            && matches!(&self.page, Some(Page::Pick(picker)) if matches!(
                (&picker.kind, preset),
                (Kind::Tools, Preset::Tools) | (Kind::Skills, Preset::Skills)
            ));
        let Some(view) = self.sessions.get_mut(&id) else {
            return;
        };
        match result {
            Ok(engine) => {
                match preset {
                    Preset::Profile => {
                        if self.current == id {
                            self.submaps.clear();
                        }
                        view.notice = format!("Profile {} loaded", engine.profile);
                    }
                    Preset::Agent => view.notice = format!("Agent {}", engine.agent_name()),
                    Preset::Effort(level) => {
                        view.notice = if level.is_default() {
                            "Reasoning effort uses the provider default".into()
                        } else {
                            format!("Reasoning effort set to {level}")
                        };
                    }
                    Preset::Policy => {}
                    Preset::Tools => view.notice = "Tool selection saved".into(),
                    Preset::Skills => view.notice = "Skill selection saved".into(),
                    Preset::Mcp(_) => view.notice = "MCP connections updated".into(),
                }
                if view.opened && preset.saves_preset() {
                    view.saved_preset = Some(engine.session_preset().clone());
                }
                view.preset_problem = None;
                view.replace_engine(engine);
                view.options = options;
                view.command_cursor = Default::default();
                view.mentions.clear();
                if update_picker {
                    match preset {
                        Preset::Tools => self.refresh_tool_picker(),
                        Preset::Skills => self.fetch_skills(),
                        _ => {}
                    }
                }
            }
            Err(error) => {
                let label = preset.label().to_ascii_lowercase();
                view.notice = safe_text(&format!("Could not load {label} · {error:#}"));
                if update_picker {
                    self.dismiss();
                }
            }
        }
    }

    pub(super) fn preset_idle(&mut self, preset: Preset) -> bool {
        if !self.settings_ready() {
            return false;
        }
        let view = self.session();
        let blocker = if view.preset_problem.is_some() && !matches!(preset, Preset::Profile) {
            Some("Saved preset unavailable · load a profile")
        } else if view.queue.save.saving()
            || (view.task.is_some() && !matches!(preset, Preset::Effort(_) | Preset::Skills))
        {
            Some("Wait for the active turn or save before changing presets")
        } else if preset.requires_empty_queue() && view.queue.pending > 0 {
            Some("Settle the queue before changing this preset")
        } else {
            None
        };
        if let Some(notice) = blocker {
            self.set_notice(notice.into());
        }
        blocker.is_none()
    }
}

pub(super) fn options_for_reopen(
    mut options: Options,
    launch: &Options,
    preset: &SessionPreset,
) -> Options {
    options.profile.clone_from(&launch.profile);
    options.agent.clone_from(&launch.agent);
    options.policy.clone_from(&launch.policy);
    options.effort = launch.effort;
    options.skill_overrides.clone_from(&launch.skill_overrides);
    options.tool_selection.clone_from(&launch.tool_selection);
    options.use_session_defaults(preset);
    options
}
