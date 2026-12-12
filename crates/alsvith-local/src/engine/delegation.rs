mod action;
mod tool;

use std::{collections::BTreeMap, sync::Arc};

use alsvith_core::{Effect, Rule, Tools};
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    config::{DelegationIsolation, DelegationPolicy, Policy, ToolFilter},
    session::{DelegatedWorktree, DelegationOrigin},
    store::{SavedDelegation, SessionPreset},
    tools::{AdmittedTools, Toolbox, tool_selected},
    workspace::{WorktreeSession, Worktrees},
};

use super::{Engine, context::ContextPlan};

pub(super) use tool::{DelegatingTools, specification};

impl Engine {
    pub async fn delegated(&self, parent: Uuid, profile: &str) -> Result<Self> {
        self.child_engine(parent, profile, DelegationIsolation::ReadOnly, None)
            .await
    }

    pub async fn delegate_session(
        &self,
        parent: Uuid,
        profile: &str,
        request: Uuid,
        resume: Option<Uuid>,
    ) -> Result<Self> {
        let session = resume.unwrap_or(request);
        let grant = self.worktree_grant(profile);
        let mut saved = self.store.saved_delegation(session).await?;
        let launch = if saved.is_none() && resume.is_none() && grant.is_some() {
            let lease = self.store.lock_delegation_launch(session)?;
            saved = self.store.saved_delegation(session).await?;
            Some(lease)
        } else {
            None
        };
        if let Some(saved) = saved {
            ensure!(
                saved.origin.parent_session == parent && saved.profile == profile,
                "select the original parent session and child profile"
            );
            let repeat = resume.is_none() && request == saved.request;
            return self.restore_delegation(session, saved, repeat).await;
        }
        ensure!(
            resume.is_none(),
            "session {session} is not a delegated child"
        );
        let Some(grant) = grant else {
            return self.delegated(parent, profile).await;
        };
        self.store.require_unused_child_id(session).await?;
        let mut prepared = self
            .prepare_child(parent, profile, session, grant.isolation)
            .await?;
        prepared.child.agent.budgets = prepared
            .child
            .agent
            .budgets
            .constrained_by(grant.reserve(self.agent.budgets)?.1);
        let mut child = prepared.start().await?;
        child._delegation_launch = launch.map(Arc::new);
        Ok(child)
    }

    pub(super) async fn restore_delegation(
        &self,
        session: Uuid,
        saved: SavedDelegation,
        repeat: bool,
    ) -> Result<Self> {
        let parent = saved.origin.parent_session;
        ensure!(
            saved.origin.parent_profile == self.profile,
            "select the original parent profile before continuing a child session"
        );
        let isolation = if saved.origin.worktree.is_some() {
            DelegationIsolation::Worktree
        } else {
            DelegationIsolation::ReadOnly
        };
        let mut child = self
            .child_engine(parent, &saved.profile, isolation, Some(&saved))
            .await?;
        if let Some(checkout) = saved.origin.worktree {
            let grant = self
                .worktree_grant(&saved.profile)
                .context("the parent no longer grants worktree delegation to this profile")?;
            let manager = child.worktrees().await?;
            let lease = manager.existing_session(&checkout.name).await?;
            child.agent.budgets = child
                .agent
                .budgets
                .constrained_by(grant.reserve(self.agent.budgets)?.1);
            if let Some(budget) = saved.origin.budget {
                child.agent.budgets = child.agent.budgets.constrained_by(budget);
            }
            child.use_child_checkout(checkout, lease)?;
        }
        let origin = child
            .delegation
            .as_mut()
            .context("missing child delegation origin")?;
        origin.budget = saved.origin.budget;
        if repeat {
            origin.call = saved.origin.call;
        }
        child.verify_session_scope(session).await
    }

    fn worktree_grant(&self, profile: &str) -> Option<&DelegationPolicy> {
        self.delegation_policy().filter(|grant| {
            grant.isolation == DelegationIsolation::Worktree
                && grant.profiles.contains(profile)
                && self.toolbox.delegation_permission() != Rule::Deny
        })
    }

    async fn prepare_child(
        &self,
        parent: Uuid,
        profile: &str,
        session: Uuid,
        isolation: DelegationIsolation,
    ) -> Result<PreparedDelegation> {
        let child = self.child_engine(parent, profile, isolation, None).await?;
        let checkout = if isolation == DelegationIsolation::Worktree {
            let manager = child.worktrees().await?;
            // The suffix lets an operator retry admission if the process exited
            // after making a checkout but before recording the child request.
            let nonce = Uuid::new_v4().simple().to_string();
            let name = format!("child-{}-{}", session.simple(), &nonce[..8]);
            let checkout = DelegatedWorktree {
                base_commit: manager.starting_commit("HEAD").await?,
                path: manager.planned_workspace(&name)?,
                name,
            };
            Some((manager, checkout))
        } else {
            None
        };
        Ok(PreparedDelegation { child, checkout })
    }

    async fn child_engine(
        &self,
        parent: Uuid,
        profile: &str,
        isolation: DelegationIsolation,
        saved: Option<&SavedDelegation>,
    ) -> Result<Self> {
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
        let editable = isolation == DelegationIsolation::Worktree;
        let previous = saved.filter(|_| editable);
        let previous_tools = previous.and_then(|saved| saved.tools.as_ref());
        let lua = self.toolbox.lua_revisions();
        let available = self
            .toolbox
            .tool_catalog(false)
            .into_iter()
            .filter(|tool| {
                matches!(
                    tool.effect,
                    Effect::WorkspaceRead | Effect::LocalCompute | Effect::OperatorInput
                ) || (editable && tool.effect == Effect::WorkspaceEdit)
            })
            .map(|tool| tool.specification.name)
            .filter(|name| tool_selected(settings.tools.as_ref(), name))
            .filter(|name| previously_admitted(previous_tools, &lua, name))
            .collect();
        let mut policy = Policy {
            public_fetch: Rule::Deny,
            process: Rule::Deny,
            integration: Rule::Deny,
            mcp: Default::default(),
            ..requested
                .restricted_by(self.toolbox.policy())
                .execution_rules()
        };
        if !editable {
            policy.workspace_edit = Rule::Deny;
        }
        if let Some(approvals) = previous.and_then(|saved| saved.approvals.as_ref()) {
            policy = policy.restricted_by(approvals);
        }
        agent.budgets = agent.budgets.constrained_by(self.agent.budgets);
        agent.delegation = None;
        agent.budgets.validate(self.context_window)?;
        let context = ContextPlan::load(&self.config, &agent, None, &[])?;
        let toolbox = Toolbox::new(
            self.toolbox.workspace().cloned(),
            policy,
            Some(ToolFilter::only(available)),
            self.model.has_tools(),
            self.workspace_shared,
            false,
        )?
        .with_folders(self.toolbox.folders().to_vec())?
        .with_config_scope(self.config.scope.clone())
        .with_lua_tools(&self.config.settings.custom_tools);
        let origin = DelegationOrigin {
            parent_session: parent,
            parent_profile: self.profile.clone(),
            call: None,
            worktree: None,
            budget: None,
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
            // A delegated task takes its work from the parent rather than from commands.
            prompt_files: Arc::default(),
            context,
            settings,
            agent,
            extensions,
            toolbox,
            scope,
            delegation: Some(origin),
            _delegated_checkout: None,
            _delegation_launch: None,
            context_window: self.context_window,
        })
    }

    async fn worktrees(&self) -> Result<Worktrees> {
        let workspace = self
            .toolbox
            .workspace()
            .filter(|_| self.workspace_shared)
            .context("select a shared Git workspace for worktree delegation")?;
        Worktrees::open(workspace.root(), self.store.directory()).await
    }

    fn use_child_checkout(
        &mut self,
        checkout: DelegatedWorktree,
        lease: WorktreeSession,
    ) -> Result<()> {
        ensure!(lease.workspace == checkout.path, "the child worktree moved");
        let identity = self.toolbox.use_worktree(&lease.workspace)?;
        self.scope = serde_json::to_string(&(&self.scope, &checkout, identity))?;
        self.workspace = Some(lease.workspace.display().to_string());
        let origin = self
            .delegation
            .as_mut()
            .context("missing child delegation origin")?;
        origin.worktree = Some(checkout);
        origin.budget = Some(self.agent.budgets);
        self._delegated_checkout = Some(Arc::new(lease));
        Ok(())
    }
}

fn previously_admitted(
    tools: Option<&AdmittedTools>,
    lua: &BTreeMap<&str, &str>,
    name: &str,
) -> bool {
    tools.is_none_or(|tools| match lua.get(name) {
        Some(revision) => tools.lua.get(name).is_some_and(|prior| prior == revision),
        None => tools.builtins.contains(name),
    })
}

struct PreparedDelegation {
    child: Engine,
    checkout: Option<(Worktrees, DelegatedWorktree)>,
}

impl PreparedDelegation {
    async fn start(self) -> Result<Engine> {
        let Self {
            mut child,
            checkout,
        } = self;
        if let Some((manager, checkout)) = checkout {
            child.toolbox.validate_scope().await?;
            let lease = manager
                .create_session(&checkout.name, &checkout.base_commit)
                .await
                .with_context(|| format!("prepare child worktree {}", checkout.name))?;
            child.use_child_checkout(checkout, lease)?;
        }
        Ok(child)
    }
}
