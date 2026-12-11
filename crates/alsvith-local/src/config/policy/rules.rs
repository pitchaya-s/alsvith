use std::collections::{BTreeMap, BTreeSet};

use alsvith_core::{Effect, Rule};
use serde::{Deserialize, Serialize};

use super::{ApprovalRetention, ToolRules, WorkspacePaths};
use crate::config::ProcessMode;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Policy {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub order: Option<u16>,
    #[serde(skip_serializing_if = "is_allow")]
    pub local_compute: Rule,
    #[serde(skip_serializing_if = "is_allow")]
    pub operator_input: Rule,
    pub workspace_read: Rule,
    pub workspace_edit: Rule,
    #[serde(skip_serializing_if = "WorkspacePaths::is_empty")]
    pub workspace_paths: WorkspacePaths,
    #[serde(skip_serializing_if = "ApprovalRetention::is_default")]
    pub remember_approvals: ApprovalRetention,
    #[serde(skip_serializing_if = "ToolRules::is_empty")]
    pub tool_rules: ToolRules,
    pub public_fetch: Rule,
    pub process: Rule,
    /// What a command started by `process_run` can reach. Unset follows `execution.process`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_mode: Option<ProcessMode>,
    /// Whether a command in the workspace shares the host network. Unset follows
    /// `execution.process`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub process_network: Option<bool>,
    pub integration: Rule,
    pub mcp: BTreeMap<String, McpPolicy>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct McpPolicy {
    pub default: Option<Rule>,
    pub tools: BTreeMap<String, Rule>,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            label: None,
            order: None,
            local_compute: Rule::Allow,
            operator_input: Rule::Allow,
            workspace_read: Rule::Allow,
            workspace_edit: Rule::Ask,
            workspace_paths: WorkspacePaths::default(),
            remember_approvals: ApprovalRetention::default(),
            tool_rules: ToolRules::default(),
            public_fetch: Rule::Ask,
            process: Rule::Ask,
            process_mode: None,
            process_network: None,
            integration: Rule::Ask,
            mcp: BTreeMap::new(),
        }
    }
}

impl Policy {
    pub(crate) fn restrict_to_code_review(&mut self) {
        self.local_compute = Rule::Deny;
        self.operator_input = Rule::Deny;
        self.workspace_edit = Rule::Deny;
        self.public_fetch = Rule::Deny;
        self.process = Rule::Deny;
        self.integration = Rule::Deny;
        self.mcp.clear();
    }

    pub fn display_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.label.as_deref().unwrap_or(id)
    }

    pub fn execution_rules(&self) -> Self {
        Self {
            label: None,
            order: None,
            ..self.clone()
        }
    }

    pub fn same_rules(&self, other: &Self) -> bool {
        self.local_compute == other.local_compute
            && self.operator_input == other.operator_input
            && self.workspace_read == other.workspace_read
            && self.workspace_edit == other.workspace_edit
            && self.workspace_paths == other.workspace_paths
            && self.remember_approvals == other.remember_approvals
            && self.tool_rules == other.tool_rules
            && self.public_fetch == other.public_fetch
            && self.process == other.process
            && self.command_mode() == other.command_mode()
            && self.command_network() == other.command_network()
            && self.integration == other.integration
            && self.mcp == other.mcp
    }

    /// Where commands run. A policy saved before this choice existed runs them on a copy.
    pub fn command_mode(&self) -> ProcessMode {
        self.process_mode.unwrap_or_default()
    }

    pub fn command_network(&self) -> bool {
        self.process_network.unwrap_or_default()
    }

    pub fn rule(&self, effect: Effect) -> Rule {
        match effect {
            Effect::LocalCompute => self.local_compute,
            Effect::OperatorInput => self.operator_input,
            Effect::WorkspaceRead => self.workspace_read,
            Effect::WorkspaceEdit => self.workspace_edit,
            Effect::PublicFetch => self.public_fetch,
            Effect::Process => self.process,
            Effect::Integration => self.integration,
            Effect::AgentDelegation => Rule::Deny,
        }
    }

    pub fn mcp_default(&self, server: &str) -> Rule {
        if self.integration == Rule::Deny {
            Rule::Deny
        } else {
            self.mcp
                .get(server)
                .and_then(|policy| policy.default)
                .unwrap_or(self.integration)
        }
    }

    pub fn mcp_rule(&self, server: &str, tool: &str) -> Rule {
        if self.integration == Rule::Deny {
            return Rule::Deny;
        }
        self.mcp
            .get(server)
            .and_then(|policy| policy.tools.get(tool))
            .copied()
            .unwrap_or_else(|| self.mcp_default(server))
    }

    /// Combines decisions after resolving each policy's server and tool overrides.
    pub fn restricted_by(&self, admitted: &Self) -> Self {
        let integration = self.integration.intersect(admitted.integration);
        let mut mcp = BTreeMap::new();
        if integration != Rule::Deny {
            let servers: BTreeSet<_> = self.mcp.keys().chain(admitted.mcp.keys()).collect();
            for server in servers {
                let fallback = self
                    .mcp_default(server)
                    .intersect(admitted.mcp_default(server));
                let tools = self
                    .mcp
                    .get(server)
                    .into_iter()
                    .chain(admitted.mcp.get(server));
                let overrides: BTreeMap<_, _> = tools
                    .flat_map(|policy| policy.tools.keys())
                    .filter_map(|tool| {
                        let decision = self
                            .mcp_rule(server, tool)
                            .intersect(admitted.mcp_rule(server, tool));
                        (decision != fallback).then(|| (tool.clone(), decision))
                    })
                    .collect();
                if fallback != integration || !overrides.is_empty() {
                    mcp.insert(
                        server.clone(),
                        McpPolicy {
                            default: (fallback != integration).then_some(fallback),
                            tools: overrides,
                        },
                    );
                }
            }
        }
        Self {
            label: self.label.clone(),
            order: self.order,
            local_compute: self.local_compute.intersect(admitted.local_compute),
            operator_input: self.operator_input.intersect(admitted.operator_input),
            workspace_read: self.workspace_read.intersect(admitted.workspace_read),
            workspace_edit: self.workspace_edit.intersect(admitted.workspace_edit),
            workspace_paths: self
                .workspace_paths
                .restricted_by(&admitted.workspace_paths),
            remember_approvals: self
                .remember_approvals
                .restricted_by(admitted.remember_approvals),
            tool_rules: self.tool_rules.restricted_by(&admitted.tool_rules),
            public_fetch: self.public_fetch.intersect(admitted.public_fetch),
            process: self.process.intersect(admitted.process),
            process_mode: (self.process_mode.is_some() || admitted.process_mode.is_some())
                .then(|| self.command_mode().min(admitted.command_mode())),
            process_network: (self.process_network.is_some() || admitted.process_network.is_some())
                .then(|| self.command_network() && admitted.command_network()),
            integration,
            mcp,
        }
    }
}

fn is_allow(rule: &Rule) -> bool {
    *rule == Rule::Allow
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_narrowed_policy_keeps_the_narrower_command_scope() {
        use crate::config::ProcessMode::{Projection, Workspace};
        let policy = |mode, network| Policy {
            process_mode: mode,
            process_network: network,
            ..Policy::default()
        };
        let wide = policy(Some(Workspace), Some(true));
        let narrowed = wide.restricted_by(&policy(Some(Projection), Some(false)));
        assert_eq!(narrowed.command_mode(), Projection);
        assert!(!narrowed.command_network());
        // A policy saved before the choice existed runs commands on a copy.
        let earlier = wide.restricted_by(&policy(None, None));
        assert_eq!(earlier.command_mode(), Projection);
        assert!(!earlier.command_network());
        let same = wide.restricted_by(&wide);
        assert_eq!(same.command_mode(), Workspace);
        assert!(same.command_network() && same.same_rules(&wide));
        assert!(!wide.same_rules(&narrowed));
        let unset = policy(None, None).restricted_by(&policy(None, None));
        assert_eq!(
            serde_json::to_value(&unset).unwrap().get("process_mode"),
            None
        );
        assert!(unset.same_rules(&policy(Some(Projection), Some(false))));
    }

    #[test]
    fn intersects_effective_mcp_rules_with_inherited_defaults() {
        let admitted: Policy = serde_json::from_value(json!({
            "integration": "ask",
            "workspace_read": "deny",
            "mcp": { "notes": { "default": "deny", "tools": { "list": "allow", "read": "allow", "edit": "ask" } } }
        })).unwrap();
        let worker: Policy = serde_json::from_value(json!({
            "integration": "allow",
            "mcp": { "notes": { "tools": { "read": "ask", "edit": "allow", "meta": "allow" } } }
        }))
        .unwrap();
        let effective = worker.restricted_by(&admitted);
        assert_eq!(effective.rule(Effect::WorkspaceRead), Rule::Deny);
        assert_eq!(effective.mcp_default("unlisted"), Rule::Ask);
        assert_eq!(effective.mcp_default("notes"), Rule::Deny);
        assert_eq!(effective.mcp_rule("notes", "list"), Rule::Allow);
        assert_eq!(effective.mcp_rule("notes", "read"), Rule::Ask);
        assert_eq!(effective.mcp_rule("notes", "edit"), Rule::Ask);
        assert_eq!(effective.mcp_rule("notes", "meta"), Rule::Deny);

        let denied = Policy {
            integration: Rule::Deny,
            ..admitted
        };
        assert_eq!(
            worker.restricted_by(&denied).mcp_rule("notes", "list"),
            Rule::Deny
        );
    }
}
