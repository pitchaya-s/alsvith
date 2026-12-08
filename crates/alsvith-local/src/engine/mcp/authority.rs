use std::collections::BTreeMap;

use crate::tools::{AdmittedMcpTools, AdmittedTools};
use anyhow::Result;
use tokio_util::sync::CancellationToken;

use super::{Engine, McpState, ServerSelection, can_expose_tools, selection_blocker};
use crate::{config::Policy, store::SessionPreset};

impl Engine {
    pub(in crate::engine) fn admit_mcp_tool_contracts(
        &self,
        admission: &mut AdmittedTools,
        servers: &BTreeMap<String, String>,
        policy: &Policy,
    ) {
        admission.mcp = servers
            .keys()
            .map(|id| {
                let contracts = self
                    .extensions
                    .mcp
                    .get(id)
                    .and_then(|config| {
                        self.toolbox
                            .remote()
                            .iter()
                            .find(|server| server.matches_configuration(id, config))
                            .cloned()
                            .or_else(|| self.mcp_pool.as_ref()?.known(id, config))
                    })
                    .map(|server| server.latest())
                    .filter(|server| !server.catalog_changed())
                    .map(|server| self.toolbox.declared_mcp_tools(&server, policy))
                    .unwrap_or(AdmittedMcpTools::Deferred);
                (id.clone(), contracts)
            })
            .collect();
        if admission
            .mcp
            .values()
            .any(|entry| matches!(entry, AdmittedMcpTools::Deferred))
        {
            admission.mcp_profile.clone_from(&self.settings.tools);
        }
    }

    pub(in crate::engine) fn admitted_mcp(
        &self,
        policy: &Policy,
        saved: Option<&SessionPreset>,
    ) -> Result<BTreeMap<String, String>> {
        let mut bindings = BTreeMap::new();
        if !self.model.has_tools() {
            return Ok(bindings);
        }
        let base = self.mcp_base();
        for (id, server) in &self.extensions.mcp {
            if server.command.is_some() && !self.toolbox.stdio_allowed(policy) {
                continue;
            }
            if !can_expose_tools(id, &server.tools, self.settings.tools.as_ref(), policy) {
                continue;
            }
            let local = self.preset.mcp.get(id);
            let stored = saved.and_then(|preset| preset.mcp.get(id));
            let selected = match stored {
                Some(ServerSelection::Disabled) => stored,
                Some(ServerSelection::Enabled { .. })
                    if saved.is_some_and(|preset| preset.profile == self.profile) =>
                {
                    local.or(stored)
                }
                _ => local,
            };
            if selection_blocker(server, selected, base)?.is_none() {
                bindings.insert(id.clone(), server.definition_fingerprint(base)?);
            }
        }
        Ok(bindings)
    }

    pub(in crate::engine) fn restrict_mcp(
        &self,
        admitted: &BTreeMap<String, String>,
    ) -> Result<Option<BTreeMap<String, ServerSelection>>> {
        let mut selections = self.preset.mcp.clone();
        let base = self.mcp_base();
        for (id, server) in &self.extensions.mcp {
            let binding = match admitted.get(id) {
                Some(definition) if server.definition_fingerprint(base)? == *definition => {
                    Some(definition)
                }
                _ => None,
            };
            match (
                selection_blocker(server, self.preset.mcp.get(id), base)?,
                binding,
            ) {
                (None, None) => {
                    selections.insert(id.clone(), ServerSelection::Disabled);
                }
                (Some(McpState::DisabledInConfig), Some(definition)) => {
                    selections.insert(
                        id.clone(),
                        ServerSelection::Enabled {
                            definition: definition.clone(),
                        },
                    );
                }
                _ => {}
            }
        }
        Ok((selections != self.preset.mcp).then_some(selections))
    }

    pub(in crate::engine) async fn connect_admitted_mcp(
        &mut self,
        selections: &BTreeMap<String, ServerSelection>,
        cancel: &CancellationToken,
    ) {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => self.toolbox.set_remote(Vec::new()),
            _ = self.discover_mcp(selections, false) => {}
        }
    }
}
