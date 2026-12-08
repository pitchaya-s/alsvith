use std::collections::HashSet;

use alsvith_core::ReasoningEffort::{
    self, High, Low, Max, Medium, Minimal, None as Disabled, XHigh,
};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{ProviderConfig, ProviderKind};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSummary {
    #[default]
    Off,
    Auto,
    Concise,
    Detailed,
}

impl ReasoningSummary {
    pub(crate) fn mode(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::Auto => Some("auto"),
            Self::Concise => Some("concise"),
            Self::Detailed => Some("detailed"),
        }
    }
}

impl ProviderConfig {
    pub fn effort_levels(&self) -> &[ReasoningEffort] {
        if let Some(levels) = &self.reasoning_efforts {
            return levels;
        }
        match self.kind {
            ProviderKind::OpenaiResponses | ProviderKind::ChatgptOauth => {
                openai_levels(&self.model)
            }
            _ => &[],
        }
    }

    pub fn validate_effort(&self, effort: ReasoningEffort) -> Result<()> {
        ensure!(
            effort.is_default() || self.effort_levels().contains(&effort),
            "model {} does not offer reasoning effort {effort}; available: {}",
            self.model,
            std::iter::once("default")
                .chain(self.effort_levels().iter().map(|level| level.as_str()))
                .collect::<Vec<_>>()
                .join(", ")
        );
        Ok(())
    }

    pub(super) fn validate_reasoning_options(&self) -> Result<()> {
        ensure!(
            self.reasoning_summary == ReasoningSummary::Off
                || matches!(
                    self.kind,
                    ProviderKind::OpenaiResponses | ProviderKind::ChatgptOauth
                )
                || (matches!(self.kind, ProviderKind::Gemini | ProviderKind::Anthropic)
                    && self.reasoning_summary == ReasoningSummary::Auto),
            "reasoning_summary requires a Responses provider, or 'auto' with Gemini or Anthropic"
        );
        if let Some(budget) = self.reasoning_token_budget {
            ensure!(
                self.kind == ProviderKind::Gemini && budget >= -1,
                "reasoning_token_budget requires Gemini and a value of -1 or greater"
            );
            ensure!(
                self.reasoning_efforts.as_ref().is_none_or(Vec::is_empty),
                "select a Gemini reasoning token budget or named effort levels"
            );
        }
        let Some(levels) = &self.reasoning_efforts else {
            return Ok(());
        };
        let native_levels: &[ReasoningEffort] = match self.kind {
            ProviderKind::Anthropic => &[Low, Medium, High, XHigh, Max],
            ProviderKind::Gemini => &[Minimal, Low, Medium, High, XHigh],
            _ => &[],
        };
        let mut unique = HashSet::new();
        for level in levels {
            ensure!(!level.is_default(), "provider default is always available");
            ensure!(
                native_levels.is_empty() || native_levels.contains(level),
                "{:?} does not support reasoning effort {level}",
                self.kind
            );
            ensure!(unique.insert(level), "duplicate reasoning effort {level}");
        }
        Ok(())
    }
}

fn openai_levels(model: &str) -> &'static [ReasoningEffort] {
    match model {
        "gpt-6-luna" | "gpt-6-sol" | "gpt-6.1-terra" => &[Disabled, Low, Medium, High, XHigh, Max],
        "gpt-6.1-sol" => &[Low, Medium, High, XHigh, Max],
        "gpt-6.2-astra" | "gpt-6.2-sol" => &[Low, Medium, High],
        "gpt-5.4" | "gpt-5.4-mini" => &[Disabled, Low, Medium, High, XHigh],
        "gpt-5" | "gpt-5-mini" | "gpt-5-nano" => &[Minimal, Low, Medium, High],
        _ => &[],
    }
}
