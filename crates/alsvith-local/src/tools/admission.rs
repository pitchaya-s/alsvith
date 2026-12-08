use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use alsvith_core::{Effect, Planning};
use serde::{Deserialize, Serialize};

use super::{BUILTIN_TOOLS, Toolbox, tool_selected};
use crate::{
    config::{Policy, ToolFilter},
    mcp::RemoteServer,
};

/// The tool identities and discovery rules authorized for a queued turn.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdmittedTools {
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub builtins: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub lua: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub mcp: BTreeMap<String, AdmittedMcpTools>,
    /// The model-facing tool filter used for servers with deferred discovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_profile: Option<ToolFilter>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum AdmittedMcpTools {
    Discovered { tools: BTreeMap<String, String> },
    Deferred,
}

impl Toolbox {
    pub(crate) fn declared_tool_admission(
        &self,
        policy: &Policy,
        planning: Option<Planning>,
    ) -> AdmittedTools {
        let allowed = |name: &str, effect| {
            self.configured_access(name, effect, None, policy, planning)
                .is_ok()
        };
        AdmittedTools {
            builtins: BUILTIN_TOOLS
                .into_iter()
                .filter(|(name, effect)| allowed(name, *effect))
                .map(|(name, _)| name.to_owned())
                .collect(),
            lua: self
                .lua_tools
                .iter()
                .filter(|(name, _)| allowed(name, Effect::LocalCompute))
                .map(|(name, tool)| (name.clone(), tool.digest().to_owned()))
                .collect(),
            ..AdmittedTools::default()
        }
    }

    pub(crate) fn declared_mcp_tools(
        &self,
        server: &RemoteServer,
        policy: &Policy,
    ) -> AdmittedMcpTools {
        AdmittedMcpTools::Discovered {
            tools: server
                .names()
                .filter(|(name, raw)| {
                    self.configured_access(
                        name,
                        Effect::Integration,
                        Some(policy.mcp_rule(server.id(), raw)),
                        policy,
                        None,
                    )
                    .is_ok()
                })
                .filter_map(|(name, _)| {
                    server
                        .tool_revision(name)
                        .map(|revision| (name.to_owned(), revision.to_owned()))
                })
                .collect(),
        }
    }

    pub(crate) fn set_tool_admission(&mut self, admission: &AdmittedTools) {
        self.admission = Some(Arc::new(admission.clone()));
    }

    pub(crate) fn tool_admission(&self) -> Option<&AdmittedTools> {
        self.admission.as_deref()
    }

    pub(super) fn admits_local_tool(&self, name: &str) -> bool {
        self.admission
            .as_ref()
            .is_none_or(|admission| match self.lua_tools.get(name) {
                Some(tool) => admission
                    .lua
                    .get(name)
                    .is_some_and(|revision| revision == tool.digest()),
                None => admission.builtins.contains(name),
            })
    }

    pub(super) fn admits_mcp_tool(&self, server: &RemoteServer, name: &str) -> bool {
        self.admission
            .as_ref()
            .is_none_or(|admission| match admission.mcp.get(server.id()) {
                Some(AdmittedMcpTools::Discovered { tools }) => tools
                    .get(name)
                    .is_some_and(|revision| server.tool_revision(name) == Some(revision.as_str())),
                Some(AdmittedMcpTools::Deferred) => {
                    tool_selected(admission.mcp_profile.as_ref(), name)
                }
                None => false,
            })
    }

    pub(crate) fn mcp_revisions(&self) -> BTreeMap<&str, &str> {
        self.remote
            .iter()
            .flat_map(|server| {
                server
                    .names()
                    .filter(|(name, _)| self.mcp_access(server, name).is_ok())
                    .filter_map(|(name, _)| {
                        server.tool_revision(name).map(|revision| (name, revision))
                    })
            })
            .collect()
    }
}
