use std::collections::BTreeMap;

use alsvith_core::{ReasoningEffort, TokenPrices};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{ReasoningSummary, Sampling, validate_id};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    OpenaiResponses,
    ChatgptOauth,
    OpenaiCompatible,
    Openrouter,
    Anthropic,
    Gemini,
}

/// How a requested output schema reaches the model.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StructuredOutputMode {
    /// The mode that suits the connection kind.
    #[default]
    Auto,
    /// Send the schema with every request.
    Schema,
    /// Describe the schema while tools are offered, then request the format once to finish.
    ///
    /// Many endpoints constrain every token to the schema, which leaves a model unable to
    /// call a tool.
    Final,
    /// Ask a compatible endpoint for a JSON object.
    JsonObject,
}

impl StructuredOutputMode {
    pub(crate) fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub model: String,
    pub base_url: Option<String>,
    pub credential: Option<String>,
    pub context_window: Option<usize>,
    pub tool_mode: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stream_usage: bool,
    #[serde(default, skip_serializing_if = "StructuredOutputMode::is_auto")]
    pub structured_output: StructuredOutputMode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_efforts: Option<Vec<ReasoningEffort>>,
    #[serde(default)]
    pub reasoning_summary: ReasoningSummary,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_token_budget: Option<i32>,
    /// Sampling controls sent with each request to this entry.
    #[serde(default, skip_serializing_if = "Sampling::is_empty")]
    pub sampling: Sampling,
    /// Seconds the endpoint may stay silent before the request counts as stalled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_seconds: Option<u32>,
    /// Whether Anthropic requests mark cache breakpoints. Unset means they do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_caching: Option<bool>,
    /// Whether the model takes pictures. Unset means requests carry them and the provider
    /// decides. With `false`, a turn that attaches a picture is refused, and pictures from
    /// earlier turns are left out of requests with a note in their place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<bool>,
    /// Prices in USD per million tokens keyed by the exact provider model ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pricing: BTreeMap<String, TokenPrices>,
    /// Other connections that answer, in this order, while this one is unavailable. Their own
    /// fallback lists are not followed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback: Vec<String>,
    /// Seconds a connection that failed is passed over when the provider names no wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_cooldown_seconds: Option<u32>,
}

/// Matches the longest quiet period that slow local models commonly need to load.
const DEFAULT_IDLE_TIMEOUT_SECONDS: u32 = 300;
const MAX_IDLE_TIMEOUT_SECONDS: u32 = 3600;
const MAX_FALLBACKS: usize = 4;
/// Long enough to outlast a typical per-minute rate limit window.
const DEFAULT_FALLBACK_COOLDOWN_SECONDS: u32 = 60;
const MAX_FALLBACK_COOLDOWN_SECONDS: u32 = 86_400;

impl ProviderConfig {
    /// An entry for `model` with every optional setting unset.
    pub fn new(kind: ProviderKind, model: impl Into<String>) -> Self {
        Self {
            kind,
            model: model.into(),
            base_url: None,
            credential: None,
            context_window: None,
            tool_mode: None,
            stream_usage: false,
            structured_output: StructuredOutputMode::default(),
            reasoning_efforts: None,
            reasoning_summary: ReasoningSummary::default(),
            reasoning_token_budget: None,
            sampling: Sampling::default(),
            idle_timeout_seconds: None,
            prompt_caching: None,
            images: None,
            pricing: BTreeMap::new(),
            fallback: Vec::new(),
            fallback_cooldown_seconds: None,
        }
    }

    pub fn window(&self) -> usize {
        self.context_window.unwrap_or(32_768)
    }

    /// The structured output mode after resolving the automatic choice.
    ///
    /// First-party OpenAI and Anthropic endpoints accept a schema beside tool calls. Other
    /// endpoints commonly do not, so they receive the schema once the tool work is done.
    pub fn structured_mode(&self) -> StructuredOutputMode {
        match (self.structured_output, self.kind) {
            (
                StructuredOutputMode::Auto,
                ProviderKind::OpenaiResponses
                | ProviderKind::ChatgptOauth
                | ProviderKind::Anthropic,
            ) => StructuredOutputMode::Schema,
            (StructuredOutputMode::Auto, _) => StructuredOutputMode::Final,
            (chosen, _) => chosen,
        }
    }

    /// Whether the model receives tools. A compatible endpoint receives them only when its
    /// entry says it implements tool calls.
    pub fn calls_tools(&self) -> bool {
        self.kind != ProviderKind::OpenaiCompatible
            || self.tool_mode.as_deref() == Some("compatible")
    }

    /// How long a failed connection is passed over when its provider asks for no wait.
    pub fn fallback_cooldown(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.fallback_cooldown_seconds
                .unwrap_or(DEFAULT_FALLBACK_COOLDOWN_SECONDS)
                .into(),
        )
    }

    /// How long a request may wait for the endpoint's next bytes.
    pub fn idle_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(
            self.idle_timeout_seconds
                .unwrap_or(DEFAULT_IDLE_TIMEOUT_SECONDS)
                .into(),
        )
    }
}

pub fn validate_provider(provider: &ProviderConfig) -> Result<()> {
    ensure!(valid_model_id(&provider.model), "invalid model name");
    ensure!(
        provider.pricing.keys().all(|model| valid_model_id(model)),
        "pricing requires exact provider model IDs"
    );
    ensure!(
        !provider.stream_usage || provider.kind == ProviderKind::OpenaiCompatible,
        "stream_usage applies to compatible Chat Completions endpoints"
    );
    ensure!(
        provider.structured_output != StructuredOutputMode::JsonObject
            || provider.kind == ProviderKind::OpenaiCompatible,
        "json_object structured output applies to compatible Chat Completions endpoints"
    );
    provider.validate_reasoning_options()?;
    provider.sampling.validate(provider.kind)?;
    ensure!(
        provider.prompt_caching.is_none() || provider.kind == ProviderKind::Anthropic,
        "prompt_caching applies to Anthropic connections. Other providers cache without a request setting"
    );
    ensure!(
        provider
            .idle_timeout_seconds
            .is_none_or(|seconds| (1..=MAX_IDLE_TIMEOUT_SECONDS).contains(&seconds)),
        "idle_timeout_seconds must be between 1 and {MAX_IDLE_TIMEOUT_SECONDS}"
    );
    ensure!(
        provider.fallback.len() <= MAX_FALLBACKS,
        "fallback lists at most {MAX_FALLBACKS} connections"
    );
    ensure!(
        provider
            .fallback
            .iter()
            .enumerate()
            .all(|(index, name)| !provider.fallback[..index].contains(name)),
        "fallback names a connection more than once"
    );
    ensure!(
        provider
            .fallback_cooldown_seconds
            .is_none_or(|seconds| (1..=MAX_FALLBACK_COOLDOWN_SECONDS).contains(&seconds)),
        "fallback_cooldown_seconds must be between 1 and {MAX_FALLBACK_COOLDOWN_SECONDS}"
    );
    if provider.kind == ProviderKind::ChatgptOauth {
        ensure!(
            provider.base_url.is_none() && provider.tool_mode.is_none(),
            "ChatGPT OAuth uses the official Responses endpoint and cannot override its transport"
        );
        let registration = provider
            .credential
            .as_deref()
            .and_then(|reference| reference.strip_prefix("chatgpt:"));
        ensure!(
            registration.is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()),
            "ChatGPT OAuth requires a registered account. Run alsvth auth login"
        );
        return Ok(());
    }
    if provider.kind == ProviderKind::Openrouter {
        ensure!(
            provider.base_url.is_none(),
            "OpenRouter uses its official API endpoint"
        );
        if let Some(id) = provider
            .credential
            .as_deref()
            .and_then(|reference| reference.strip_prefix("openrouter:"))
        {
            ensure!(
                uuid::Uuid::parse_str(id).is_ok(),
                "invalid OpenRouter account ID"
            );
            ensure!(
                provider.tool_mode.is_none(),
                "OpenRouter uses native function calling"
            );
            return Ok(());
        }
    }
    if provider.kind == ProviderKind::Gemini
        && let Some(id) = provider
            .credential
            .as_deref()
            .and_then(|reference| reference.strip_prefix("google_adc:"))
    {
        ensure!(
            provider.base_url.is_none() && provider.tool_mode.is_none(),
            "Google OAuth uses the official Gemini API endpoint"
        );
        ensure!(
            uuid::Uuid::parse_str(id).is_ok(),
            "invalid Google account ID"
        );
        return Ok(());
    }
    if let Some(credential) = &provider.credential {
        if let Some(variable) = credential.strip_prefix("env:") {
            ensure!(
                !variable.is_empty()
                    && variable
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
                "invalid environment credential reference"
            );
        } else if let Some(name) = credential.strip_prefix("keyring:") {
            validate_id(name)?;
        } else {
            bail!("credentials must be env:NAME or keyring:NAME references");
        }
    }
    if provider.kind == ProviderKind::OpenaiCompatible {
        ensure!(
            provider.base_url.is_some() && provider.context_window.is_some(),
            "compatible endpoints require base_url and context_window"
        );
        ensure!(
            provider
                .tool_mode
                .as_deref()
                .is_none_or(|value| value == "compatible"),
            "unsupported compatible endpoint tool mode"
        );
    } else {
        ensure!(
            provider.tool_mode.is_none(),
            "tool_mode is only for compatible endpoints"
        );
    }
    crate::provider::endpoint(provider)?;
    Ok(())
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/-_:.@".contains(c))
}
