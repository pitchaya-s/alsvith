use std::collections::BTreeMap;

use alsvith_core::{Effect, Model};
use anyhow::Result;
use sha2::{Digest, Sha256};

use crate::{
    engine::Engine,
    store::goals::{GoalAuthority, GoalGrant},
};

impl Engine {
    pub(super) fn goal_grant(&self) -> Result<(GoalAuthority, String)> {
        let declaration = self.goal_declaration()?;
        let tools = self.admit_tools(self.toolbox.policy(), &declaration.mcp_servers, None)?;
        let grant = GoalAuthority::Declared(Box::new(GoalGrant {
            fingerprint: declaration.fingerprint,
            mcp_servers: declaration.mcp_servers,
            tools,
        }));
        Ok((grant, declaration.local_catalog))
    }

    pub(in crate::engine) fn matches_goal_authority(
        &self,
        expected: &GoalAuthority,
    ) -> Result<bool> {
        let declaration = self.goal_declaration()?;
        Ok(expected.accepts(&declaration.fingerprint, &declaration.local_catalog))
    }

    fn goal_declaration(&self) -> Result<GoalDeclaration> {
        let mcp_servers = self.admitted_mcp(self.toolbox.policy(), None)?;
        let local_catalog = self.goal_local_catalog()?;
        let fingerprint = if mcp_servers.is_empty() && self.preset.disabled_tools.is_empty() {
            local_catalog.clone()
        } else {
            let declaration = (&local_catalog, &mcp_servers, &self.preset.disabled_tools);
            format!("{:x}", Sha256::digest(serde_json::to_vec(&declaration)?))
        };
        Ok(GoalDeclaration {
            fingerprint,
            local_catalog,
            mcp_servers,
        })
    }

    // This is also the fingerprint written by earlier goals with a local-only catalog.
    fn goal_local_catalog(&self) -> Result<String> {
        let mut tools = self.tool_catalog(false);
        tools.retain(|tool| tool.effect != Effect::Integration);
        tools
            .sort_unstable_by(|left, right| left.specification.name.cmp(&right.specification.name));
        let exposed: Vec<_> = tools
            .iter()
            .map(|tool| (&tool.specification, tool.permission))
            .collect();
        let children = self.delegation_profiles(self.delegation_policy())?;
        let mut value = serde_json::to_value((
            &self.scope,
            &self.profile,
            &self.settings,
            &self.agent,
            self.toolbox.policy(),
            exposed,
            BTreeMap::<String, String>::new(),
            self.model.prices(),
            self.context_window,
            &self.config.settings.workspace.exclude,
            self.context
                .assemble(&self.agent.context, self.guidance_workspace(), "", "")?,
            children,
        ))?;
        value.sort_all_objects();
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &value)?;
        let revisions = self.toolbox.lua_revisions();
        if !revisions.is_empty() {
            serde_json::to_writer(&mut digest, &revisions)?;
        }
        Ok(format!("{:x}", digest.finalize()))
    }
}

struct GoalDeclaration {
    fingerprint: String,
    local_catalog: String,
    mcp_servers: BTreeMap<String, String>,
}
