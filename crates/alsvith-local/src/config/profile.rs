use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{ToolFilter, enabled_by_default};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Profile {
    pub agent: String,
    #[serde(
        deserialize_with = "super::list",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub agents: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub agent_overrides: BTreeMap<String, Map<String, Value>>,
    pub provider: Option<String>,
    pub tools: Option<ToolFilter>,
    #[serde(
        default,
        deserialize_with = "present_value",
        skip_serializing_if = "Option::is_none"
    )]
    pub mcp: Option<Value>,
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub skills: Map<String, Value>,
    pub policy: Option<String>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            agent: "general".into(),
            agents: Vec::new(),
            agent_overrides: BTreeMap::new(),
            provider: None,
            tools: None,
            mcp: None,
            skills: Map::new(),
            policy: None,
        }
    }
}

impl Profile {
    pub fn agent_cycle(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.agent.as_str())
            .filter(|_| !self.agents.contains(&self.agent))
            .chain(self.agents.iter().map(String::as_str))
    }
}

fn present_value<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Execution {
    pub concurrent_turns: usize,
    pub queued_requests_per_session: u32,
    pub planning: PlanningSettings,
    pub process: super::ProcessSettings,
    /// Commands run after tool calls and before a turn ends.
    pub checks: super::Checks,
}

impl Default for Execution {
    fn default() -> Self {
        Self {
            concurrent_turns: 4,
            queued_requests_per_session: 32,
            planning: PlanningSettings::default(),
            process: Default::default(),
            checks: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlanningSettings {
    pub instructions: String,
    pub revision_instructions: String,
    pub apply_prompt: String,
    pub public_fetch: bool,
}

impl Default for PlanningSettings {
    fn default() -> Self {
        Self {
            instructions: "Inspect relevant evidence and propose a concrete plan for the user's task. Identify decisions, risks, and how to verify the result. Return the complete plan in your final answer. This turn is for planning. Leave changes for a later execution turn.".into(),
            revision_instructions: "Revise the saved plan using the operator's feedback and return the complete revised plan.".into(),
            apply_prompt: "Implement the approved plan below. Follow the active tool policies and report how you verified the result.".into(),
            public_fetch: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub kind: String,
    pub skill: Option<String>,
    pub prompt: Option<String>,
    pub workflow: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Notifications {
    pub completion: String,
    pub include_content: bool,
}

impl Default for Notifications {
    fn default() -> Self {
        Self {
            completion: "status".into(),
            include_content: false,
        }
    }
}
