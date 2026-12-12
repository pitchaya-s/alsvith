use std::sync::Arc;

use alsvith_local::{
    config::LoadedConfig,
    engine::{Engine, Options},
    store::{SessionHistory, SessionPreset},
};
use anyhow::Result;

use super::{Controller, Preset, TerminalAction, Update, presets::options_for_reopen};
use crate::{safe_text, setup::Connected};

pub(in crate::tui) struct ReloadedSession {
    pub engine: Arc<Engine>,
    pub options: Options,
    pub preset: Option<SessionPreset>,
    pub history: Option<SessionHistory>,
}

impl Controller {
    pub(super) fn connect_provider(&mut self) {
        if self.busy() > 0 || self.saving() {
            self.set_notice("Finish or cancel active runs before saving a new provider".into());
            return;
        }
        let engine = &self.session().engine;
        self.terminal_action = Some(TerminalAction::ConnectProvider {
            config: engine.config.clone(),
            data: engine.store.directory().to_path_buf(),
        });
        self.next_request();
    }

    pub(crate) fn finish_provider_connection(&mut self, result: Result<Option<Connected>>) {
        let connected = match result {
            Ok(Some(connected)) => connected,
            Ok(None) => {
                self.set_notice("Provider setup cancelled".into());
                return;
            }
            Err(error) => {
                self.set_notice(safe_text(&format!("Provider setup stopped · {error:#}")));
                return;
            }
        };
        let view = self.session();
        let config = match LoadedConfig::load(view.engine.config.path.clone()) {
            Ok(config) => Arc::new(config),
            Err(error) => {
                self.set_notice(safe_text(&format!(
                    "Provider saved · reload required · {error:#}"
                )));
                return;
            }
        };
        let mut options = view.options.clone();
        options.provider = Some(connected.provider.clone());
        options.model = config
            .settings
            .providers
            .get(&connected.provider)
            .map(|provider| provider.model.clone());
        options.discovered_context_window = None;
        options.effort = Some(Default::default());
        self.switch_with(config, options);
    }

    pub(super) fn select_provider(&mut self, id: &str) {
        let view = self.session();
        if id == view.engine.provider_id {
            return;
        }
        let Some(provider) = view.engine.config.settings.providers.get(id) else {
            self.set_notice(safe_text(&format!("Unknown provider {id:?}")));
            return;
        };
        let mut options = view.options.clone();
        options.provider = Some(id.to_owned());
        // Use the model shown in the picker even when startup used ALSVITH_MODEL.
        options.model = Some(provider.model.clone());
        options.discovered_context_window = None;
        options.effort = Some(Default::default());
        self.switch(options);
    }

    pub(super) fn select_model(&mut self, id: &str, window: Option<usize>) {
        let view = self.session();
        if id == view.engine.model.model_name() {
            return;
        }
        let mut options = view.options.clone();
        options.provider = Some(view.engine.provider_id.clone());
        options.model = Some(id.to_owned());
        options.discovered_context_window = window;
        options.effort = Some(Default::default());
        self.switch(options);
    }

    pub(super) fn select_profile(&mut self, name: &str) {
        if !self.preset_idle(Preset::Profile) {
            return;
        }
        let view = self.session();
        let engine = view.engine.clone();
        let Ok((_, profile)) = engine.config.profile(Some(name)) else {
            self.set_notice("Profile unavailable".into());
            return;
        };
        let mut options = view.options.clone();
        options.profile = Some(name.into());
        options.agent = None;
        if view.preset_problem.is_some()
            || profile.policy.is_some()
            || profile
                .agent_overrides
                .get(&profile.agent)
                .is_some_and(|agent| agent.contains_key("policy"))
        {
            options.policy = None;
        }
        options.effort = None;
        options.skill_overrides = Default::default();
        options.session_extensions = Default::default();
        options.tool_selection = Default::default();
        if profile
            .provider
            .as_ref()
            .is_some_and(|id| id != &engine.provider_id)
        {
            options.provider = None;
            options.model = None;
            options.discovered_context_window = None;
            self.switch(options);
            return;
        }
        self.load_preset(Preset::Profile, options);
    }

    pub(super) fn select_policy(&mut self, name: &str) {
        if !self.preset_idle(Preset::Policy) {
            return;
        }
        let view = self.session();
        if !view.engine.config.settings.policies.contains_key(name) {
            self.set_notice(safe_text(&format!("Unknown policy {name:?}")));
            return;
        }
        let mut options = view.options.clone();
        options.profile = Some(view.engine.profile.clone());
        options.policy = Some(name.into());
        self.load_preset(Preset::Policy, options);
    }

    pub(super) fn switch(&mut self, options: Options) {
        self.switch_with(self.session().engine.config.clone(), options);
    }

    fn switch_with(&mut self, config: Arc<LoadedConfig>, mut options: Options) {
        if !self.settings_ready() {
            return;
        }
        let engine = self.session().engine.clone();
        let destination = config
            .profile(options.profile.as_deref())
            .and_then(|(_, profile)| {
                config
                    .provider_id(&profile, options.provider.as_deref())
                    .map(|id| id == engine.provider_id)
            });
        let same_provider = match destination {
            Ok(same) => same,
            Err(error) => {
                self.set_notice(safe_text(&format!("Connection unchanged · {error:#}")));
                return;
            }
        };
        if same_provider && self.uses_ephemeral_key() {
            self.set_notice(
                "Restart to change settings for a connection with an ephemeral key".into(),
            );
            return;
        }
        if !same_provider {
            options.share_workspace = Some(false);
        }
        let store = engine.store.clone();
        let tx = self.tx.settled.clone();
        let session = self.current;
        let request = self.start_settings_request();
        self.set_notice("Opening a new session".into());
        tokio::spawn(async move {
            let result = async {
                config.scope.validate()?;
                Engine::load(config, store, &options, None)
                    .await
                    .map(Arc::new)
            }
            .await;
            let _ = tx.send(Update::Connection(request, session, options, result));
        });
    }

    pub(super) fn reload(&mut self) {
        if !self.settings_ready() {
            return;
        }
        let view = self.session();
        if view.task.is_some() || view.queue.save.saving() {
            self.set_notice("Finish or cancel this turn before reloading".into());
            return;
        }
        if self.uses_ephemeral_key() {
            self.set_notice("Restart to reload with an ephemeral key".into());
            return;
        }
        let store = view.engine.store.clone();
        let path = view.engine.config.path.clone();
        let mut options = view.options.clone();
        let engine = view.engine.clone();
        let mut saved = view.saved_preset.clone();
        let opened = view.opened;
        let shared =
            engine.workspace.is_some() && engine.workspace_shared && !engine.model.is_local();
        let restore = opened && view.scope_mismatch();
        let launch_policy = self.launch_options.policy.clone();
        if let Some(preset) = saved.as_ref() {
            if restore {
                options =
                    options_for_reopen(self.launch_options.clone(), &self.launch_options, preset);
                if let Some(target) = &preset.target {
                    options.use_session_target(target);
                }
            } else if view.preset_problem.is_some() {
                options = options_for_reopen(options, &self.launch_options, preset);
            }
        }
        if opened && !restore {
            options
                .profile
                .get_or_insert_with(|| engine.profile.clone());
            options.provider = Some(engine.provider_id.clone());
            options.model = Some(engine.model.model_name().to_owned());
        }
        let id = view.id;
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        tokio::spawn(async move {
            let result = async {
                let config =
                    Arc::new(tokio::task::spawn_blocking(move || LoadedConfig::load(path)).await??);
                let removed_policy = options
                    .policy
                    .take_if(|id| !config.settings.policies.contains_key(id));
                if let Some(policy) = removed_policy.as_ref() {
                    anyhow::ensure!(
                        Some(policy) != launch_policy.as_ref(),
                        "startup policy {policy:?} is unavailable"
                    );
                }
                let replacement = if opened {
                    engine.reopen_session(config, &options, id).await?
                } else if shared && options.share_workspace == Some(true) {
                    engine.rebuild_in_scope(config, &options).await?
                } else {
                    Engine::load(config, store.clone(), &options, None).await?
                };
                if let Some(prior) = saved
                    .as_ref()
                    .filter(|prior| prior.policy.is_some() && prior.policy == removed_policy)
                {
                    let mut updated = prior.clone();
                    updated.policy = None;
                    replacement
                        .save_session_preset(id, Some(prior.clone()), updated.clone(), false)
                        .await?;
                    saved = Some(updated);
                }
                let history = if restore {
                    let history = replacement.browse_session(id).await?;
                    anyhow::ensure!(
                        history.state.preset == saved,
                        "saved settings changed. Reopen the session."
                    );
                    Some(history)
                } else {
                    if opened {
                        anyhow::ensure!(
                            store.session_preset(id).await? == saved,
                            "saved settings changed. Reopen the session."
                        );
                    }
                    None
                };
                Ok(Box::new(ReloadedSession {
                    engine: Arc::new(replacement),
                    options,
                    preset: saved,
                    history,
                }))
            }
            .await;
            let _ = tx.send(Update::Reloaded(request, id, result));
        });
    }
}
