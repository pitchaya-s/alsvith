use std::collections::BTreeMap;

use alsvith_core::{DOCUMENT_MEDIA_TYPE, ReasoningEffort, TokenPrices};
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ReasoningSummary, Sampling, validate_id};
use crate::headers::HeaderSettings;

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

/// Why a connection cannot send a picture or a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MediaRefusal {
    /// The connection says that its model takes no pictures.
    NoPictures,
    /// The connection says that its model takes no PDF documents.
    NoDocuments,
    /// The provider takes pictures, but not of this type.
    MediaType,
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
    /// Whether the model reads PDF documents. Unset means requests carry them and the provider
    /// decides. With `false`, a turn that attaches one is refused, and documents from earlier
    /// turns and tool results are left out of requests with a note in their place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub documents: Option<bool>,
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
    /// HTTP headers sent with every request to this connection.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    /// Header names mapped to `env:` or `keyring:` references, for headers that carry secrets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub header_credentials: BTreeMap<String, String>,
    /// URL query parameters added to every request, such as an API version.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub query: BTreeMap<String, String>,
    /// Fields added to the body of every inference request, such as a provider's routing
    /// options. They may add to an object that Alsvith sends but not replace a value in it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub body: BTreeMap<String, Value>,
}

/// Matches the longest quiet period that slow local models commonly need to load.
const DEFAULT_IDLE_TIMEOUT_SECONDS: u32 = 300;
const MAX_IDLE_TIMEOUT_SECONDS: u32 = 3600;
const MAX_FALLBACKS: usize = 4;
/// Long enough to outlast a typical per-minute rate limit window.
const DEFAULT_FALLBACK_COOLDOWN_SECONDS: u32 = 60;
const MAX_FALLBACK_COOLDOWN_SECONDS: u32 = 86_400;
const MAX_QUERY_PARAMETERS: usize = 16;
const MAX_QUERY_VALUE_BYTES: usize = 1024;
const MAX_BODY_FIELDS: usize = 32;
const MAX_BODY_BYTES: usize = 16 * 1024;
const MAX_BODY_DEPTH: usize = 8;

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
            documents: None,
            pricing: BTreeMap::new(),
            fallback: Vec::new(),
            fallback_cooldown_seconds: None,
            headers: BTreeMap::new(),
            header_credentials: BTreeMap::new(),
            query: BTreeMap::new(),
            body: BTreeMap::new(),
        }
    }

    pub(crate) fn header_settings(&self) -> HeaderSettings<'_> {
        HeaderSettings {
            owner: "connection",
            literal: &self.headers,
            secret: &self.header_credentials,
        }
    }

    /// The headers that Alsvith sets on requests to this connection.
    fn own_headers(&self) -> &'static [&'static str] {
        match self.kind {
            ProviderKind::Anthropic => &["anthropic-version", "x-api-key"],
            ProviderKind::Gemini => &["authorization", "x-goog-api-key", "x-goog-user-project"],
            _ if self.credential.is_some() => &["authorization"],
            _ => &[],
        }
    }

    fn validate_body(&self) -> Result<()> {
        fn depth(value: &Value) -> usize {
            match value {
                Value::Array(items) => 1 + items.iter().map(depth).max().unwrap_or(0),
                Value::Object(fields) => 1 + fields.values().map(depth).max().unwrap_or(0),
                _ => 0,
            }
        }
        if self.body.is_empty() {
            return Ok(());
        }
        ensure!(
            self.body.len() <= MAX_BODY_FIELDS,
            "body sets at most {MAX_BODY_FIELDS} fields"
        );
        ensure!(
            self.body.keys().all(|name| !name.is_empty()),
            "body field names cannot be empty"
        );
        ensure!(
            serde_json::to_vec(&self.body)?.len() <= MAX_BODY_BYTES
                && self
                    .body
                    .values()
                    .all(|value| depth(value) < MAX_BODY_DEPTH),
            "body takes up to {} KiB of JSON nested up to {MAX_BODY_DEPTH} levels",
            MAX_BODY_BYTES / 1024
        );
        crate::provider::check_body(self)
    }

    fn validate_query(&self) -> Result<()> {
        ensure!(
            self.query.len() <= MAX_QUERY_PARAMETERS,
            "query sets at most {MAX_QUERY_PARAMETERS} parameters"
        );
        for (name, value) in &self.query {
            ensure!(
                (1..=64).contains(&name.len())
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte)),
                "query parameter names need 1 to 64 letters, digits, '-', '_' or '.'"
            );
            ensure!(
                value.len() <= MAX_QUERY_VALUE_BYTES && !value.chars().any(char::is_control),
                "query parameter {name} needs a value of up to {MAX_QUERY_VALUE_BYTES} bytes on one line"
            );
            ensure!(
                !(self.kind == ProviderKind::Gemini && name == "alt"),
                "query parameter alt is set by Alsvith on Gemini connections"
            );
        }
        Ok(())
    }

    /// Why a picture or document of `media_type` cannot go to this connection, if it cannot.
    /// Gemini takes PNG, JPEG and WebP pictures but not GIF.
    pub fn media_refusal(&self, media_type: &str) -> Option<MediaRefusal> {
        if media_type == DOCUMENT_MEDIA_TYPE {
            (self.documents == Some(false)).then_some(MediaRefusal::NoDocuments)
        } else if self.images == Some(false) {
            Some(MediaRefusal::NoPictures)
        } else if self.kind == ProviderKind::Gemini && media_type == "image/gif" {
            Some(MediaRefusal::MediaType)
        } else {
            None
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
    provider.validate_query()?;
    provider.validate_body()?;
    provider
        .header_settings()
        .validate(|_| false, provider.own_headers(), validate_reference)?;
    if provider.kind == ProviderKind::ChatgptOauth {
        ensure!(
            provider.base_url.is_none()
                && provider.tool_mode.is_none()
                && provider.headers.is_empty()
                && provider.header_credentials.is_empty()
                && provider.query.is_empty()
                && provider.body.is_empty(),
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
        validate_reference(credential)?;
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

fn validate_reference(reference: &str) -> Result<()> {
    if let Some(variable) = reference.strip_prefix("env:") {
        ensure!(
            !variable.is_empty()
                && variable
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "invalid environment credential reference"
        );
    } else if let Some(name) = reference.strip_prefix("keyring:") {
        validate_id(name)?;
    } else {
        bail!("credentials must be env:NAME or keyring:NAME references");
    }
    Ok(())
}

fn valid_model_id(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= 200
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "/-_:.@".contains(c))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn with(kind: ProviderKind, change: impl FnOnce(&mut ProviderConfig)) -> Result<()> {
        let mut provider = ProviderConfig::new(kind, "fixture-model");
        provider.credential = Some("env:FIXTURE_KEY".into());
        if kind == ProviderKind::OpenaiCompatible {
            provider.base_url = Some("http://127.0.0.1:9/v1".into());
            provider.context_window = Some(8192);
        }
        change(&mut provider);
        validate_provider(&provider)
    }

    #[test]
    fn extra_headers_leave_out_the_ones_each_kind_of_connection_sets() {
        let header = |name: &str| BTreeMap::from([(name.to_owned(), "value".to_owned())]);
        let error = |kind, name: &str| {
            with(kind, |provider| provider.headers = header(name))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error(ProviderKind::OpenaiResponses, "Authorization"),
            "conflicting connection header authorization"
        );
        assert_eq!(
            error(ProviderKind::Gemini, "x-goog-api-key"),
            "conflicting connection header x-goog-api-key"
        );
        with(ProviderKind::Anthropic, |provider| {
            provider.headers = header("authorization");
        })
        .unwrap();
        // A compatible endpoint without a credential can take its authorization from a header.
        with(ProviderKind::OpenaiCompatible, |provider| {
            provider.credential = None;
            provider.header_credentials =
                BTreeMap::from([("Authorization".into(), "env:TOKEN".into())]);
        })
        .unwrap();
    }

    #[test]
    fn query_parameters_stay_few_short_and_clear_of_the_stream_switch() {
        let query = |pairs: &[(&str, &str)]| {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .collect::<BTreeMap<_, _>>()
        };
        with(ProviderKind::Gemini, |provider| {
            provider.query = query(&[("api-version", "2025-01-01")]);
        })
        .unwrap();
        let error = |kind, pairs: &[(&str, &str)]| {
            with(kind, |provider| provider.query = query(pairs))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            error(ProviderKind::Gemini, &[("alt", "json")]),
            "query parameter alt is set by Alsvith on Gemini connections"
        );
        assert_eq!(
            error(ProviderKind::Anthropic, &[("", "1")]),
            "query parameter names need 1 to 64 letters, digits, '-', '_' or '.'"
        );
        let long = "v".repeat(1025);
        assert_eq!(
            error(ProviderKind::Anthropic, &[("v", &long)]),
            "query parameter v needs a value of up to 1024 bytes on one line"
        );
        let many: Vec<_> = (0..17).map(|n| (format!("p{n}"), String::new())).collect();
        let many: Vec<_> = many.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(
            error(ProviderKind::Anthropic, &many),
            "query sets at most 16 parameters"
        );
    }

    #[test]
    fn body_fields_add_to_a_request_without_replacing_what_it_holds() {
        let body =
            |value: Value| -> BTreeMap<String, Value> { serde_json::from_value(value).unwrap() };
        let error = |kind, value: Value| {
            with(kind, |provider| provider.body = body(value))
                .unwrap_err()
                .to_string()
        };
        with(ProviderKind::Openrouter, |provider| {
            provider.body = body(json!({
                "plugins": [{"id": "file-parser", "pdf": {"engine": "cloudflare-ai"}}],
                "provider": {"order": ["fixture"], "allow_fallbacks": false},
            }));
        })
        .unwrap();
        // Fields may join an object that every request holds.
        with(ProviderKind::Gemini, |provider| {
            provider.body = body(json!({"generationConfig": {"responseModalities": ["TEXT"]}}));
        })
        .unwrap();
        assert_eq!(
            error(
                ProviderKind::Gemini,
                json!({"generationConfig": {"maxOutputTokens": 9}})
            ),
            "the connection's body field generationConfig.maxOutputTokens would replace a value that Alsvith sets. Use the matching connection setting instead"
        );
        for (kind, field) in [
            (ProviderKind::OpenaiCompatible, "messages"),
            (ProviderKind::OpenaiResponses, "input"),
            (ProviderKind::Anthropic, "max_tokens"),
            (ProviderKind::Gemini, "contents"),
        ] {
            let message = error(kind, json!({field: []}));
            assert!(
                message.contains(&format!("body field {field} would")),
                "{message}"
            );
        }
        // A sampling setting is a value that requests hold.
        let message = with(ProviderKind::Anthropic, |provider| {
            provider.sampling.temperature = serde_json::Number::from_f64(0.2);
            provider.body = body(json!({"temperature": 1.0}));
        })
        .unwrap_err()
        .to_string();
        assert!(
            message.contains("body field temperature would"),
            "{message}"
        );

        let many: Value = (0..33).map(|n| (format!("f{n}"), json!(n))).collect();
        assert_eq!(
            error(ProviderKind::Anthropic, many),
            "body sets at most 32 fields"
        );
        let deep = (0..8).fold(json!(1), |value, _| json!({"a": value}));
        assert_eq!(
            error(ProviderKind::Anthropic, json!({"metadata": deep})),
            "body takes up to 16 KiB of JSON nested up to 8 levels"
        );
        let large = "x".repeat(16 * 1024);
        assert_eq!(
            error(ProviderKind::Anthropic, json!({"note": large})),
            "body takes up to 16 KiB of JSON nested up to 8 levels"
        );
    }

    #[test]
    fn a_chatgpt_connection_keeps_its_transport() {
        let error = with(ProviderKind::ChatgptOauth, |provider| {
            provider.credential = Some(format!("chatgpt:{}", uuid::Uuid::nil()));
            provider.headers = BTreeMap::from([("X-Team".into(), "research".into())]);
        })
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "ChatGPT OAuth uses the official Responses endpoint and cannot override its transport"
        );
        let error = with(ProviderKind::ChatgptOauth, |provider| {
            provider.credential = Some(format!("chatgpt:{}", uuid::Uuid::nil()));
            provider.body = BTreeMap::from([("metadata".into(), json!({"team": "research"}))]);
        })
        .unwrap_err();
        assert!(error.to_string().starts_with("ChatGPT OAuth"), "{error}");
    }
}
