use std::path::PathBuf;

use alsvith_core::{Budget, ReasoningEffort};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use super::{ContextPolicy, DelegationPolicy, Profile, Settings, merge};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Agent {
    pub instructions: String,
    pub system_prompt_file: Option<PathBuf>,
    pub memory: MemoryPolicy,
    pub context: ContextPolicy,
    pub budgets: Budget,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<ReasoningEffort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation: Option<DelegationPolicy>,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryPolicy {
    #[default]
    Manual,
    Relevant,
}

impl Settings {
    pub fn resolve_agent(
        &self,
        mut profile: Profile,
        requested: Option<&str>,
    ) -> Result<(Profile, Agent)> {
        if let Some(name) = requested {
            profile.agent = name.to_owned();
        }
        let name = &profile.agent;
        let agent = self
            .agents
            .get(name)
            .with_context(|| format!("unknown agent {name:?}"))?;
        let mut agent = agent.clone();
        if let Some(mut overrides) = profile.agent_overrides.remove(name) {
            if let Some(policy) = overrides.remove("policy") {
                profile.policy = serde_json::from_value(policy)
                    .with_context(|| format!("validate policy override for agent {name:?}"))?;
            }
            let mut value = serde_json::to_value(&agent)?;
            merge(&mut value, serde_json::Value::Object(overrides));
            agent = serde_json::from_value(value)
                .with_context(|| format!("validate overrides for agent {name:?}"))?;
        }
        profile.agents.clear();
        profile.agent_overrides.clear();
        Ok((profile, agent))
    }
}
