use std::sync::Arc;

use alsvith_core::ReasoningEffort;
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    config::LoadedConfig,
    mcp::ServerSelection,
    store::{SavedDelegation, SessionPreset, SessionTarget, Store},
};

use super::{Engine, Options, WorkspaceSelection};

impl Options {
    pub(super) fn session_preset(&self, profile: String, target: SessionTarget) -> SessionPreset {
        SessionPreset {
            profile,
            agent: self.agent.clone(),
            policy: self.policy.clone(),
            effort: self.effort,
            disabled_tools: self.tool_selection.disabled_tools.clone(),
            skill_overrides: self.skill_overrides.snapshot(),
            mcp: self.tool_selection.mcp.clone(),
            target: Some(target),
        }
    }

    pub fn use_session_defaults(&mut self, preset: &SessionPreset) {
        let same_profile = self
            .profile
            .as_deref()
            .is_none_or(|profile| profile == preset.profile);
        if same_profile {
            self.profile.get_or_insert_with(|| preset.profile.clone());
            self.agent = self.agent.take().or_else(|| preset.agent.clone());
            self.policy = self.policy.take().or_else(|| preset.policy.clone());
            self.effort = self.effort.or(preset.effort);
            self.skill_overrides = preset
                .skill_overrides
                .clone()
                .followed_by(&self.skill_overrides);
        }
        self.tool_selection
            .disabled_tools
            .extend(preset.disabled_tools.iter().cloned());
        for (id, selection) in &preset.mcp {
            if same_profile || matches!(selection, ServerSelection::Disabled) {
                self.tool_selection
                    .mcp
                    .entry(id.clone())
                    .or_insert_with(|| selection.clone());
            }
        }
    }

    pub fn use_session_target(&mut self, target: &SessionTarget) {
        if self
            .provider
            .as_deref()
            .is_none_or(|id| id == target.connection)
            && self.model.as_deref().is_none_or(|id| id == target.model)
        {
            self.discovered_context_window = self
                .discovered_context_window
                .or(target.discovered_context_window);
        }
        self.provider
            .get_or_insert_with(|| target.connection.clone());
        self.model.get_or_insert_with(|| target.model.clone());
        self.use_session_workspace(target);
    }

    pub fn use_session_workspace(&mut self, target: &SessionTarget) {
        if matches!(self.workspace, WorkspaceSelection::Configured) {
            self.workspace = WorkspaceSelection::selected(target.workspace.clone());
        }
        self.share_workspace.get_or_insert(target.share_workspace);
    }
}

impl Engine {
    pub async fn load_for_resume(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        session: Uuid,
    ) -> Result<Self> {
        let mut engine = Self::load_saved(config, store, options, ephemeral, session, true).await?;
        engine.refresh_mcp(false).await;
        Ok(engine)
    }

    /// Resolve the review's recipient without starting its configured MCP connections.
    pub async fn load_for_code_review(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        resume: Option<Uuid>,
    ) -> Result<Self> {
        match resume {
            Some(session) => {
                Self::load_saved(config, store, options, ephemeral, session, true).await
            }
            None => Self::build(config, store, options, ephemeral, None).await,
        }
    }

    /// Resolve a queued request's recipient while using the worker's current settings.
    pub async fn load_for_queued_session(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        session: Uuid,
    ) -> Result<Self> {
        Self::load_saved(config, store, options, ephemeral, session, false).await
    }

    async fn load_saved(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        session: Uuid,
        use_preset: bool,
    ) -> Result<Self> {
        if let Some(child) = store
            .saved_delegation(session)
            .await?
            .filter(|child| child.origin.worktree.is_some())
        {
            return Self::load_delegation(config, store, options, ephemeral, None, session, child)
                .await;
        }
        let mut options = options.clone();
        if let Some(preset) = store.session_preset(session).await? {
            if let Some(target) = &preset.target {
                options.use_session_target(target);
            }
            if use_preset {
                options.use_session_defaults(&preset);
            }
        }
        Self::build(config, store, &options, ephemeral, None)
            .await?
            .verify_session_scope(session)
            .await
    }

    pub async fn reopen_session(
        &self,
        config: Arc<LoadedConfig>,
        options: &Options,
        session: Uuid,
    ) -> Result<Self> {
        config.scope.validate()?;
        if let Some(child) = self
            .store
            .saved_delegation(session)
            .await?
            .filter(|child| child.origin.worktree.is_some())
        {
            return Self::load_delegation(
                config,
                self.store.clone(),
                options,
                None,
                Some(self),
                session,
                child,
            )
            .await;
        }
        let mut engine = Self::build(config, self.store.clone(), options, None, Some(self))
            .await?
            .verify_session_scope(session)
            .await?;
        engine.refresh_mcp(false).await;
        Ok(engine)
    }

    async fn load_delegation(
        config: Arc<LoadedConfig>,
        store: Store,
        options: &Options,
        ephemeral: Option<String>,
        reusable: Option<&Self>,
        session: Uuid,
        child: SavedDelegation,
    ) -> Result<Self> {
        let parent = child.origin.parent_session;
        let preset = store
            .session_preset(parent)
            .await?
            .context("the original parent session has no saved settings")?;
        let mut options = options.clone();
        options.profile = Some(preset.profile.clone());
        options.use_session_defaults(&preset);
        if let Some(target) = &preset.target {
            options.use_session_target(target);
        }
        Self::build(config, store, &options, ephemeral, reusable)
            .await?
            .restore_delegation(session, child, false)
            .await
    }

    pub(super) async fn verify_session_scope(self, session: Uuid) -> Result<Self> {
        ensure!(
            self.matches_session_scope(session).await?,
            "session destination or workspace differs. Use the original connection and workspace"
        );
        Ok(self)
    }

    pub async fn matches_session_scope(&self, session: Uuid) -> Result<bool> {
        self.store
            .session_has_scope(session, self.scope.clone(), self.workspace.clone())
            .await
    }

    pub fn session_preset(&self) -> &SessionPreset {
        &self.preset
    }

    pub async fn save_session_preset(
        &self,
        session: Uuid,
        expected: Option<SessionPreset>,
        preset: SessionPreset,
        require_empty_queue: bool,
    ) -> Result<()> {
        self.store
            .replace_session_preset(
                session,
                self.scope.clone(),
                expected,
                preset,
                require_empty_queue,
            )
            .await
    }

    pub fn with_effort(&self, effort: ReasoningEffort) -> Result<Self> {
        self.model.validate_effort(effort)?;
        let mut replacement = self.clone();
        replacement.effort = effort;
        replacement.preset.effort = Some(effort);
        Ok(replacement)
    }
}
