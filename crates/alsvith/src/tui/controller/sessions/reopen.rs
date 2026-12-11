use std::sync::Arc;

use alsvith_local::{
    config::{ActionArgs, LoadedConfig},
    engine::{Engine, Options},
    store::{SessionPreset, TranscriptPosition},
};
use anyhow::Result;
use uuid::Uuid;

use super::OpenedSession;
use crate::{
    safe_text,
    tui::{
        Launch,
        controller::{Controller, Update, presets::options_for_reopen},
        state::Session,
    },
};

impl Controller {
    /// Shows the conversation that the command line asked for in place of a new one.
    pub(in crate::tui) async fn open_at_launch(&mut self, launch: Launch) -> Result<()> {
        match launch {
            Launch::New => {}
            Launch::Session(id) => self.open_session(id),
            Launch::Choose(list_scope) => self.open_session_picker(
                "",
                &ActionArgs {
                    list_scope,
                    ..ActionArgs::default()
                },
            ),
            Launch::Latest(override_scope) => {
                let engine = &self.session().engine;
                let scope = override_scope.unwrap_or(engine.config.settings.workspace.list_scope);
                let filter = self.workspace_filter(scope).into();
                let latest = engine.store.list_sessions(1, filter, Vec::new()).await?;
                match latest.first() {
                    Some(session) => self.open_session(session.id),
                    None => self.set_notice("No earlier conversation to continue".into()),
                }
            }
        }
        Ok(())
    }

    pub(in crate::tui::controller) fn open_session(&mut self, id: Uuid) {
        self.open_session_at(id, None);
    }

    pub(in crate::tui::controller) fn open_session_at(&mut self, id: Uuid, anchor: Option<i64>) {
        let cached = self.sessions.get(&id);
        if cached.is_some_and(|view| {
            view.task.is_some()
                || view.queue.save.saving()
                || self.settings_requests.contains_key(&id)
        }) {
            self.focus_session(id);
            if let Some(sequence) = anchor {
                self.load_transcript(TranscriptPosition::Around(sequence));
            }
            return;
        }
        let active = self.session();
        let scoped = cached.filter(|view| !view.scope_mismatch());
        let source = scoped.unwrap_or(active);
        let refresh = !Arc::ptr_eq(&source.engine.config, &active.engine.config)
            && source.engine.config.scope.validate().is_err();
        let opened = cached.is_none_or(|view| view.opened);
        if !opened && !refresh {
            self.focus_session(id);
            return;
        }
        let opening = SessionOpening {
            engine: source.engine.clone(),
            options: source.options.clone(),
            launch: self.launch_options.clone(),
            config: if refresh {
                active.engine.config.clone()
            } else {
                source.engine.config.clone()
            },
            cached: scoped.is_some(),
            prior: scoped.and_then(|view| view.saved_preset.clone()),
            retry: cached.is_some_and(|view| view.preset_problem.is_some()),
        };
        let tx = self.tx.settled.clone();
        let request = self.next_request();
        self.set_notice("Loading session".into());
        tokio::spawn(async move {
            let result = opening.open(id, anchor, opened).await.map(Box::new);
            let _ = tx.send(Update::History(request, id, result));
        });
    }
}

pub(super) struct SessionOpening {
    engine: Arc<Engine>,
    options: Options,
    launch: Options,
    config: Arc<LoadedConfig>,
    cached: bool,
    prior: Option<SessionPreset>,
    retry: bool,
}

impl SessionOpening {
    pub(super) fn from_branch(source: &Session, launch: Options) -> Self {
        Self {
            engine: source.engine.clone(),
            options: source.options.clone(),
            launch,
            config: source.engine.config.clone(),
            cached: true,
            prior: source.saved_preset.clone(),
            retry: source.preset_problem.is_some(),
        }
    }

    pub(super) async fn open(
        mut self,
        id: Uuid,
        anchor: Option<i64>,
        opened: bool,
    ) -> Result<OpenedSession> {
        let refresh = !Arc::ptr_eq(&self.engine.config, &self.config);
        if !opened {
            self.bind_live_connection();
            let engine = self
                .engine
                .rebuild_in_scope(self.config, &self.options)
                .await?;
            return Ok(OpenedSession {
                engine: Arc::new(engine),
                options: self.options,
                history: None,
                transcript: None,
                preset_problem: None,
                draft: None,
            });
        }

        let saved = self.engine.store.session_preset(id).await?;
        let restore = saved.is_some() && (!self.cached || self.retry || saved != self.prior);
        let mut preset_problem = None;
        if restore || refresh {
            let matches_scope = self.engine.matches_session_scope(id).await?;
            let options = self.restored_options(saved.as_ref(), matches_scope);
            match self.engine.reopen_session(self.config, &options, id).await {
                Ok(engine) => {
                    self.engine = Arc::new(engine);
                    self.options = options;
                }
                Err(error) => preset_problem = Some(safe_text(&format!("{error:#}"))),
            }
        }
        let history = self.engine.browse_session(id).await?;
        if history.state.preset != saved {
            preset_problem =
                Some("Saved settings changed during opening. Reopen the session.".into());
        }
        let transcript = if let Some(sequence) = anchor {
            self.engine
                .store
                .transcript_page(id, TranscriptPosition::Around(sequence))
                .await?
        } else {
            None
        };
        Ok(OpenedSession {
            engine: self.engine,
            options: self.options,
            history: Some(history),
            transcript,
            preset_problem,
            draft: None,
        })
    }

    fn restored_options(&self, preset: Option<&SessionPreset>, matches_scope: bool) -> Options {
        let target = preset
            .and_then(|preset| preset.target.as_ref())
            .filter(|_| !matches_scope);
        let mut options = if target.is_some() {
            self.launch.clone()
        } else {
            self.options.clone()
        };
        if let Some(preset) = preset {
            options = options_for_reopen(options, &self.launch, preset);
        }
        if let Some(target) = target {
            options.use_session_target(target);
        } else {
            options.provider = Some(self.engine.provider_id.clone());
            options.model = Some(self.engine.model.model_name().to_owned());
        }
        if !self.cached
            || !matches_scope
            || options.profile.as_deref() != Some(self.engine.profile.as_str())
        {
            options.session_extensions = Default::default();
        }
        options
    }

    fn bind_live_connection(&mut self) {
        self.options.profile = Some(self.engine.profile.clone());
        self.options.provider = Some(self.engine.provider_id.clone());
        self.options.model = Some(self.engine.model.model_name().to_owned());
    }
}
