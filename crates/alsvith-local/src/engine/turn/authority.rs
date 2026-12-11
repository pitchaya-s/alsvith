use std::{borrow::Cow, collections::BTreeMap};

use crate::tools::AdmittedTools;
use alsvith_core::{Planning, Rule};
use anyhow::Result;
use tokio_util::sync::CancellationToken;

use super::{Engine, Invocation};
use crate::{config::Policy, store::SessionPreset, tools::DELEGATE_TOOL};

impl Engine {
    pub(in crate::engine) fn admit_tools(
        &self,
        policy: &Policy,
        servers: &BTreeMap<String, String>,
        planning: Option<Planning>,
    ) -> Result<AdmittedTools> {
        let mut admission = self.toolbox.declared_tool_admission(policy, planning);
        self.admit_mcp_tool_contracts(&mut admission, servers, policy);
        if planning.is_none()
            && !self.toolbox.disabled_in_session(DELEGATE_TOOL)
            && policy.tool_rules.catalog_rule(DELEGATE_TOOL) != Rule::Deny
            && let Some(grant) = self.delegation_policy()
        {
            admission.delegation = Some(self.delegation_revision(grant)?);
        }
        Ok(admission)
    }

    pub(super) fn policy_for_session(&self, preset: &SessionPreset) -> Result<Policy> {
        let (_, profile) = self.config.profile(Some(&preset.profile))?;
        let (profile, _) = self
            .config
            .settings
            .resolve_agent(profile, preset.agent.as_deref())?;
        let (_, policy) = self.config.policy(&profile, preset.policy.as_deref())?;
        Ok(policy)
    }

    pub(super) async fn with_admitted_authority(
        &self,
        input: &Invocation,
        cancel: &CancellationToken,
    ) -> Result<Cow<'_, Self>> {
        let approval_limit = input
            .approval_policy
            .as_deref()
            .filter(|policy| !self.toolbox.policy().same_rules(policy));
        let tool_limits = !input.disabled_tools.is_subset(&self.preset.disabled_tools);
        let code_review = input.code_review.is_some();
        let mcp_limits = match (&input.mcp_servers, code_review) {
            (Some(admitted), false) => self.restrict_mcp(admitted)?,
            _ => None,
        };
        let connect = if code_review {
            None
        } else {
            mcp_limits
                .as_ref()
                .or_else(|| self.mcp_discovery_pending().then_some(&self.preset.mcp))
        };
        if !code_review
            && approval_limit.is_none()
            && !tool_limits
            && connect.is_none()
            && input.tool_admission.is_none()
        {
            return Ok(Cow::Borrowed(self));
        }

        let mut engine = self.clone();
        if let Some(admission) = &input.tool_admission {
            engine.toolbox.set_tool_admission(admission);
        }
        if let Some(limit) = approval_limit {
            engine.toolbox.restrict_approvals(limit)?;
            engine.retain_permitted_mcp_connections();
        }
        if code_review {
            engine.toolbox.restrict_to_code_review();
        }
        if tool_limits {
            let disabled = input
                .disabled_tools
                .union(&self.preset.disabled_tools)
                .cloned()
                .collect();
            engine.set_disabled_tools(&disabled);
        }
        if let Some(selections) = connect {
            engine.connect_admitted_mcp(selections, cancel).await;
        }
        Ok(Cow::Owned(engine))
    }
}
