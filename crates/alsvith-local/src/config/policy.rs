mod calls;
mod paths;
mod retention;
mod rules;

use anyhow::{Context, Result, ensure};

pub use calls::{ToolInputRule, ToolPermission, ToolRuleDecision, ToolRules};
pub use paths::{PathRule, WorkspacePaths};
pub use retention::ApprovalRetention;
pub use rules::{McpPolicy, Policy};

use super::{LoadedConfig, Profile};
use crate::mcp::{valid_tool_name, validate_server_id};

const DEFAULT_POLICY_LABEL: &str = "Ask for approval";

pub(super) fn validate(policy: &Policy) -> Result<()> {
    ensure!(
        policy.label.as_ref().is_none_or(|label| {
            !label.trim().is_empty() && label.len() <= 128 && !label.chars().any(char::is_control)
        }),
        "invalid approval policy label"
    );
    ensure!(
        policy.mcp.len() <= 64,
        "a policy accepts at most 64 MCP server rules"
    );
    for (server, settings) in &policy.mcp {
        validate_server_id(server)?;
        ensure!(
            settings.tools.len() <= 256,
            "MCP policy for {server:?} accepts at most 256 tool rules"
        );
        for name in settings.tools.keys() {
            ensure!(
                valid_tool_name(name),
                "invalid MCP tool name {name:?} in policy for {server:?}"
            );
        }
    }
    crate::workspace::validate_path_permissions(&policy.workspace_paths)?;
    crate::tools::validate_tool_rules(&policy.tool_rules)?;
    Ok(())
}

impl LoadedConfig {
    pub fn policy(
        &self,
        profile: &Profile,
        requested: Option<&str>,
    ) -> Result<(Option<String>, Policy)> {
        let selected =
            requested
                .or(profile.policy.as_deref())
                .or(self.settings.defaults.policy.as_deref());
        let Some(name) = selected else {
            return Ok((None, Policy::default()));
        };
        let policy = self
            .settings
            .policies
            .get(name)
            .cloned()
            .with_context(|| format!("unknown policy {name:?}"))?;
        Ok((Some(name.into()), policy))
    }

    pub fn policy_label<'a>(&'a self, id: Option<&'a str>) -> &'a str {
        let Some(id) = id else {
            return DEFAULT_POLICY_LABEL;
        };
        self.settings
            .policies
            .get(id)
            .map_or(id, |policy| policy.display_name(id))
    }
}
