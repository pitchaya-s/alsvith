use std::collections::BTreeSet;

use alsvith_core::{CompactionPolicy, ToolResultContext};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    Agent,
    Workspace,
    Memory,
    Skill,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContextPolicy {
    pub sources: Vec<ContextSource>,
    pub max_instruction_bytes: usize,
    pub tool_results: ToolResultContext,
    pub compaction: CompactionPolicy,
}

impl Default for ContextPolicy {
    fn default() -> Self {
        use ContextSource::*;
        Self {
            sources: vec![Agent, Workspace, Memory, Skill],
            max_instruction_bytes: 64 * 1024,
            tool_results: ToolResultContext::default(),
            compaction: CompactionPolicy::default(),
        }
    }
}

impl ContextPolicy {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            (1024..=65536).contains(&self.max_instruction_bytes),
            "context max_instruction_bytes must be 1024 to 65536"
        );
        ensure!(
            self.sources.iter().collect::<BTreeSet<_>>().len() == self.sources.len(),
            "context source list contains a duplicate"
        );
        self.compaction.validate()?;
        Ok(())
    }
}
