mod action;
mod tool;

use crate::session::DelegationOrigin;
use alsvith_core::{Effect, Rule, Tools};
use anyhow::{Result, ensure};
use uuid::Uuid;

use crate::{
    config::{Policy, ToolFilter},
    store::SessionPreset,
    tools::{Toolbox, tool_selected},
};

use super::{Engine, context::ContextPlan};

pub(super) use tool::{DelegatingTools, specification};

impl Engine {
    pub async fn delegated(&self, parent: Uuid, profile: &str) -> Result<Self> {
        ensure!(self.delegation.is_none(), "delegate from a root session");
        ensure!(
            self.store
                .session_has_scope(parent, self.scope.clone(), self.workspace.clone())
                .await?,
            "select the parent session's connection and workspace before delegating"
        );
        self.toolbox.validate_scope().await?;
        let (profile, settings) = self.config.profile(Some(profile))?;
        let (settings, mut agent) = self.config.settings.resolve_agent(settings, None)?;
        let (policy_id, requested) = self.config.policy(&settings, None)?;
        let extensions = self.config.settings.extensions(&settings)?;
        ensure!(
            settings
                .provider
                .as_ref()
                .is_none_or(|provider| provider == &self.provider_id),
            "the child profile selects a different provider. Select a profile for the parent's connection"
        );
        let effort = self.config.effort(&agent, None);
        self.model.validate_effort(effort)?;
        let readable = self
            .toolbox
            .tool_catalog(false)
            .into_iter()
            .filter(|tool| {
                matches!(
                    tool.effect,
                    Effect::WorkspaceRead | Effect::LocalCompute | Effect::OperatorInput
                )
            })
            .map(|tool| tool.specification.name)
            .filter(|name| tool_selected(settings.tools.as_ref(), name))
            .collect();
        let policy = Policy {
            workspace_edit: Rule::Deny,
            public_fetch: Rule::Deny,
            process: Rule::Deny,
            integration: Rule::Deny,
            mcp: Default::default(),
            ..requested
                .restricted_by(self.toolbox.policy())
                .execution_rules()
        };
        agent.budgets = agent.budgets.constrained_by(self.agent.budgets);
        agent.delegation = None;
        agent.budgets.validate(self.context_window)?;
        let context = ContextPlan::load(&self.config, &agent, None, &[])?;
        let toolbox = Toolbox::new(
            self.toolbox.workspace().cloned(),
            policy,
            Some(ToolFilter::only(readable)),
            self.model.has_tools(),
            self.workspace_shared,
            false,
        )?
        .with_config_scope(self.config.scope.clone())
        .with_lua_tools(&self.config.settings.custom_tools);
        let origin = DelegationOrigin {
            parent_session: parent,
            parent_profile: self.profile.clone(),
            call: None,
        };
        let scope = serde_json::to_string(&("delegation", &self.scope, &origin, &profile))?;
        Ok(Self {
            config: self.config.clone(),
            store: self.store.clone(),
            preset: SessionPreset {
                profile: profile.clone(),
                agent: None,
                policy: None,
                effort: None,
                disabled_tools: Default::default(),
                skill_overrides: Default::default(),
                mcp: Default::default(),
                target: None,
            },
            profile,
            policy_id,
            provider_id: self.provider_id.clone(),
            workspace: self.workspace.clone(),
            model: self.model.clone(),
            effort,
            workspace_shared: self.workspace_shared,
            process_available: false,
            connection_notices: Vec::new(),
            mcp_catalog: None,
            mcp_pool: None,
            context,
            settings,
            agent,
            extensions,
            toolbox,
            scope,
            delegation: Some(origin),
            context_window: self.context_window,
        })
    }
}
