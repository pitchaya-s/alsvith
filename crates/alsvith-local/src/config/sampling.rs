use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Number;

use super::ProviderKind;

/// Sampling controls sent with every request to one provider entry.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sampling {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_p: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
}

impl Sampling {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    pub(super) fn validate(&self, kind: ProviderKind) -> Result<()> {
        if self.is_empty() {
            return Ok(());
        }
        ensure!(
            kind != ProviderKind::ChatgptOauth,
            "ChatGPT OAuth does not accept sampling settings"
        );
        if let Some(temperature) = &self.temperature {
            let limit = if kind == ProviderKind::Anthropic {
                1.0
            } else {
                2.0
            };
            let value = finite(temperature, "temperature")?;
            ensure!(
                (0.0..=limit).contains(&value),
                "sampling.temperature must be between 0 and {limit} for this provider"
            );
        }
        if let Some(top_p) = &self.top_p {
            let value = finite(top_p, "top_p")?;
            ensure!(
                value > 0.0 && value <= 1.0,
                "sampling.top_p must be greater than 0 and at most 1"
            );
        }
        if let Some(top_k) = self.top_k {
            ensure!(top_k >= 1, "sampling.top_k must be at least 1");
            ensure!(
                kind != ProviderKind::OpenaiResponses,
                "sampling.top_k is unavailable on Responses providers"
            );
        }
        ensure!(
            self.seed.is_none()
                || matches!(
                    kind,
                    ProviderKind::OpenaiCompatible
                        | ProviderKind::Openrouter
                        | ProviderKind::Gemini
                ),
            "sampling.seed applies to Chat Completions and Gemini providers"
        );
        Ok(())
    }
}

fn finite(number: &Number, field: &str) -> Result<f64> {
    number
        .as_f64()
        .filter(|value| value.is_finite())
        .with_context(|| format!("sampling.{field} must be a finite number"))
}
