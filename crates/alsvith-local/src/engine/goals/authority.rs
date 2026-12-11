use std::{collections::BTreeMap, sync::Arc};

use alsvith_core::{Effect, Model, TOOL_SEARCH};
use anyhow::Result;

use crate::{
    engine::Engine,
    store::goals::{GoalAuthority, GoalCatalog, GoalGrant},
};

impl Engine {
    pub(super) fn goal_grant(&self) -> Result<(GoalAuthority, String, Arc<GoalCatalog>)> {
        let catalog = self.goal_catalog()?;
        let local = catalog.local_fingerprint(|_| true)?;
        let mcp_servers = self.admitted_mcp(self.toolbox.policy(), None)?;
        let fingerprint = catalog.fingerprint(&local, &mcp_servers)?;
        let tools = self.admit_tools(self.toolbox.policy(), &mcp_servers, None)?;
        let grant = GoalAuthority::Declared(Box::new(GoalGrant {
            fingerprint,
            mcp_servers,
            tools,
        }));
        Ok((grant, local, Arc::new(catalog)))
    }

    pub(in crate::engine) fn matches_goal_authority(
        &self,
        expected: &GoalAuthority,
    ) -> Result<bool> {
        self.goal_environment()?.satisfies(expected)
    }

    fn goal_catalog(&self) -> Result<GoalCatalog> {
        let tools = self
            .tool_catalog(false)
            .into_iter()
            // A worker can bind a goal before it connects to the admitted MCP servers.
            .filter(|tool| {
                tool.effect != Effect::Integration && tool.specification.name != TOOL_SEARCH
            })
            .map(|tool| (tool.specification, tool.permission));
        let children = self.delegation_profiles(self.delegation_policy())?;
        GoalCatalog::new(
            (
                &self.scope,
                &self.profile,
                &self.settings,
                &self.agent,
                self.toolbox.policy(),
            ),
            tools,
            (
                BTreeMap::<String, String>::new(),
                self.model.prices(),
                self.context_window,
                &self.config.settings.workspace.exclude,
                self.context
                    .assemble(&self.agent.context, self.guidance_workspace(), "", "")?,
                children,
            ),
            &self.toolbox.lua_revisions(),
            &self.preset.disabled_tools,
        )
    }
}
