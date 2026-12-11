use std::{fmt::Write, sync::Arc};

use crate::session::DelegatedCall;
use alsvith_core::{
    Budget, Call, Effect, Model, Plan, PreparedTool, Rule, ToolConcurrency, ToolSpec, Tools,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    config::{Agent, DelegationIsolation, DelegationPolicy, Policy, Profile},
    engine::Engine,
    tools::{DELEGATE_TOOL, Toolbox, tool_selected},
};

use super::action::{ChildSlots, DelegateAction};

impl Engine {
    pub(in crate::engine) fn delegation_policy(&self) -> Option<&DelegationPolicy> {
        self.agent.delegation.as_ref().filter(|policy| {
            self.delegation.is_none()
                && self.model.has_tools()
                && tool_selected(self.settings.tools.as_ref(), DELEGATE_TOOL)
                && policy
                    .profiles
                    .iter()
                    .any(|name| self.child_uses_recipient(name))
                && self.toolbox.tool_admission().is_none_or(|admission| {
                    admission.delegation.as_ref().is_some_and(|admitted| {
                        self.delegation_revision(policy)
                            .is_ok_and(|revision| &revision == admitted)
                    })
                })
        })
    }

    pub(in crate::engine) fn delegation_revision(
        &self,
        grant: &DelegationPolicy,
    ) -> Result<String> {
        let children = self.delegation_profiles(Some(grant))?;
        let mut value = serde_json::to_value((grant, self.agent.budgets, children))?;
        value.sort_all_objects();
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &value)?;
        Ok(format!("{:x}", digest.finalize()))
    }

    pub(in crate::engine) fn delegation_profiles(
        &self,
        grant: Option<&DelegationPolicy>,
    ) -> Result<Vec<(&str, Profile, Agent, Policy)>> {
        grant
            .into_iter()
            .flat_map(|grant| grant.profiles.iter())
            .filter_map(|profile| self.config.settings.profiles.get_key_value(profile))
            .map(|(id, profile)| {
                let (profile, agent) = self.config.settings.resolve_agent(profile.clone(), None)?;
                let (_, policy) = self.config.policy(&profile, None)?;
                Ok((id.as_str(), profile, agent, policy))
            })
            .collect()
    }

    fn child_uses_recipient(&self, profile: &str) -> bool {
        self.config
            .settings
            .profiles
            .get(profile)
            .is_some_and(|profile| {
                profile
                    .provider
                    .as_ref()
                    .is_none_or(|provider| provider == &self.provider_id)
            })
    }
}

pub(in crate::engine) fn specification(parent: &Engine, policy: &DelegationPolicy) -> ToolSpec {
    let profiles: Vec<_> = policy
        .profiles
        .iter()
        .filter(|name| parent.child_uses_recipient(name))
        .collect();
    let mut description = match policy.isolation {
        DelegationIsolation::ReadOnly => "Ask a named read-only agent to work on a separate task. Include the information the child needs in the task.",
        DelegationIsolation::Worktree => "Ask a named agent to work in a separate Git worktree at the parent's committed HEAD. Include the information the child needs in the task. Child edits stay in that worktree.",
    }.to_owned();
    let parallel = policy.parallel_limit();
    if parallel > 1 {
        write!(description, " Submit separate calls together for up to {parallel} independent tasks. Submit dependent tasks after receiving the results.").expect("writing to a string cannot fail");
    }
    ToolSpec {
        name: DELEGATE_TOOL.into(),
        needs_operator: false,
        description,
        schema: json!({
            "type": "object",
            "properties": {
                "profile": {"type": "string", "enum": profiles},
                "task": {"type": "string", "minLength": 1, "maxLength": 16384},
            },
            "required": ["profile", "task"],
            "additionalProperties": false,
        }),
    }
}

pub(in crate::engine) struct DelegatingTools<'a> {
    parent: &'a Engine,
    toolbox: &'a Toolbox,
    session: Uuid,
    request: Uuid,
    policy: &'a DelegationPolicy,
    child_budget: Budget,
    children: Arc<ChildSlots>,
}

impl<'a> DelegatingTools<'a> {
    pub(in crate::engine) fn new(
        parent: &'a Engine,
        toolbox: &'a Toolbox,
        session: Uuid,
        request: Uuid,
        policy: &'a DelegationPolicy,
        child_budget: Budget,
        children_used: u32,
    ) -> Self {
        Self {
            parent,
            toolbox,
            session,
            request,
            policy,
            child_budget,
            children: Arc::new(ChildSlots::new(policy.max_children, children_used)),
        }
    }
}

#[async_trait]
impl Tools for DelegatingTools<'_> {
    fn approval_offer(
        &self,
        action: &dyn alsvith_core::Action,
    ) -> Option<alsvith_core::ApprovalOffer> {
        self.toolbox.approval_offer(action)
    }

    fn specifications(&self) -> Vec<ToolSpec> {
        let mut tools = self.toolbox.specifications();
        if self.toolbox.delegation_permission() != Rule::Deny {
            tools.push(specification(self.parent, self.policy));
        }
        tools
    }

    fn can_defer(&self, name: &str) -> bool {
        self.toolbox.can_defer(name)
    }

    fn rule(&self, name: &str) -> Rule {
        if name == DELEGATE_TOOL {
            self.toolbox.delegation_permission()
        } else {
            self.toolbox.rule(name)
        }
    }

    fn rule_for_call(&self, call: &Call) -> Rule {
        if call.name == DELEGATE_TOOL {
            let catalog = self.toolbox.delegation_permission();
            self.toolbox
                .evaluate_call(&call.name, &call.arguments, catalog, |_| {})
                .0
        } else {
            self.toolbox.rule_for_call(call)
        }
    }

    fn concurrency(&self, name: &str) -> ToolConcurrency {
        if name == DELEGATE_TOOL {
            let limit = self.policy.parallel_limit().min(self.children.remaining()) as usize;
            ToolConcurrency::AgentDelegations { limit }
        } else {
            self.toolbox.concurrency(name)
        }
    }

    async fn validate_scope(&self) -> Result<()> {
        self.toolbox.validate_scope().await
    }

    async fn finish_check(
        &self,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<Option<alsvith_core::FinishObjection>> {
        self.toolbox.finish_check(cancel).await
    }

    fn finish_attempts(&self) -> u32 {
        self.toolbox.finish_attempts()
    }

    async fn prepare(&self, call: &Call) -> Result<PreparedTool> {
        if call.name != DELEGATE_TOOL {
            return self.toolbox.prepare(call).await;
        }
        ensure!(
            self.rule_for_call(call) != Rule::Deny,
            "delegation denied by policy"
        );
        ensure!(
            self.children.remaining() > 0,
            "this turn has used its child allotment"
        );
        if self.policy.isolation == DelegationIsolation::ReadOnly {
            self.toolbox.mark_changed();
        }
        let requested: ChildTask = serde_json::from_value(call.arguments.clone())?;
        ensure!(
            self.policy.profiles.contains(&requested.profile)
                && self.parent.child_uses_recipient(&requested.profile),
            "child profile is outside the delegation grant"
        );
        ensure!(
            !requested.task.trim().is_empty() && requested.task.len() <= 16 * 1024,
            "child task must contain 1 to 16384 bytes of text"
        );
        let session = Uuid::new_v4();
        let mut prepared = self
            .parent
            .prepare_child(
                self.session,
                &requested.profile,
                session,
                self.policy.isolation,
            )
            .await?;
        let child = &mut prepared.child;
        // Bind the initial child request to its approved proposal. The child's
        // conversation scope still allows the operator to inspect and follow up.
        child
            .delegation
            .as_mut()
            .context("missing child delegation origin")?
            .call = Some(DelegatedCall {
            request_id: self.request,
            call_id: call.id.clone(),
        });
        child.agent.budgets = child.agent.budgets.constrained_by(self.child_budget);
        let limits = child.agent.budgets;
        ensure!(
            limits.cost_usd.is_none() || child.model.unpriced().is_none(),
            "the child's cost budget requires pricing for its model and its fallbacks"
        );
        let names = child
            .tool_catalog(false)
            .into_iter()
            .map(|tool| tool.specification.name)
            .collect::<Vec<_>>()
            .join(", ");
        let names = if names.is_empty() { "None" } else { &names };
        let mut preview = format!(
            "Child profile {}\nModel {}\nAvailable tools {names}\n{} steps · {} tool calls · {} seconds · {} output tokens per response",
            child.profile,
            child.model.label(),
            limits.steps,
            limits.tool_calls,
            limits.wall_seconds,
            limits.output_tokens,
        );
        if let Some(tokens) = limits.total_tokens {
            write!(preview, "\n{tokens} total model tokens")?;
        }
        if let Some(cost) = limits.cost_usd {
            write!(preview, "\n${cost} estimated cost limit")?;
        }
        if let Some((_, checkout)) = &prepared.checkout {
            write!(
                preview,
                "\nWorktree {}\nPath {}\nStarting commit {}",
                checkout.name,
                checkout.path.display(),
                checkout.base_commit
            )?;
        }
        write!(preview, "\n\n{}", requested.task)?;
        let plan = Plan {
            effect: Effect::AgentDelegation,
            target: session.to_string(),
            preview,
        };
        Ok(PreparedTool::Action(Box::new(DelegateAction::new(
            prepared,
            session,
            requested.task,
            plan,
            self.children.clone(),
        ))))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChildTask {
    profile: String,
    task: String,
}
