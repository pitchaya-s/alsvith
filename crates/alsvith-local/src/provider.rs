mod catalog;
mod fallback;
mod redaction;
mod response;
mod wire;

use std::{net::IpAddr, path::Path, time::Duration};

use alsvith_core::{
    Completion, Inference, Message, Model, ModelDelta, ModelReply, ModelSink, ModelUnavailable,
    ReasoningEffort, TokenPrices, Usage,
};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use futures_util::{StreamExt, stream};
use reqwest::{
    Client, RequestBuilder,
    header::{self, HeaderMap},
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use url::{Host, Url};

use crate::{
    accounts::{inference::Connection, openrouter},
    config::{MediaRefusal, ProviderConfig, ProviderKind, StructuredOutputMode, validate_provider},
};

use redaction::{RedactingSink, clean_reply};

const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_FRAME_BYTES: usize = 2 * 1024 * 1024;

pub struct HttpModel {
    connection: String,
    configuration: ProviderConfig,
    destination: Url,
    label: String,
    credential: Option<String>,
    /// Headers from the connection's settings, with their secrets read.
    headers: HeaderMap,
    header_secrets: Vec<String>,
    account: Option<Connection>,
    client: Client,
    fallbacks: Option<fallback::Fallbacks>,
}

impl HttpModel {
    pub fn effort_levels(&self) -> &[ReasoningEffort] {
        self.configuration.effort_levels()
    }

    pub fn validate_effort(&self, effort: ReasoningEffort) -> Result<()> {
        self.configuration.validate_effort(effort)
    }

    pub fn new(
        id: &str,
        configuration: ProviderConfig,
        ephemeral: Option<String>,
        data_dir: &Path,
    ) -> Result<Self> {
        validate_provider(&configuration)?;
        let mut destination = endpoint(&configuration)?;
        if !configuration.query.is_empty() {
            destination
                .query_pairs_mut()
                .extend_pairs(&configuration.query);
        }
        let (headers, header_secrets) = configuration.header_settings().resolve()?;
        let account = Connection::open(&configuration, ephemeral.is_some(), data_dir)?;
        let credential = if account.is_some() {
            None
        } else if ephemeral.is_some() {
            ephemeral
        } else {
            configuration
                .credential
                .as_deref()
                .map(crate::credentials::resolve)
                .transpose()?
        };
        if credential.is_none()
            && account.is_none()
            && configuration.kind != ProviderKind::OpenaiCompatible
        {
            bail!(
                "{} requires a credential reference or a key for this invocation",
                configuration.model
            );
        }
        if let Some(secret) = credential.as_deref() {
            ensure!(
                !secret.is_empty()
                    && secret.len() <= 4096
                    && secret.bytes().all(|b| b.is_ascii_graphic()),
                "credential has an invalid length or contains invalid characters"
            );
        }
        let label = format!(
            "{id}/{} @ {}",
            configuration.model,
            destination.origin().ascii_serialization()
        );
        let mut client = Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never());
        if destination.scheme() == "https" {
            client = client.https_only(true);
        }
        Ok(Self {
            connection: id.to_owned(),
            configuration,
            destination,
            label,
            credential,
            headers,
            header_secrets,
            account,
            client: client.build()?,
            fallbacks: None,
        })
    }

    /// Let `models` answer, in order, while this connection is unavailable. A connection that
    /// fails is passed over for the wait its provider names, or for `cooldown`.
    pub fn with_fallbacks(mut self, models: Vec<HttpModel>, cooldown: Duration) -> Self {
        if !models.is_empty() {
            self.fallbacks = Some(fallback::Fallbacks::new(models, cooldown));
        }
        self
    }

    fn fallback_models(&self) -> &[HttpModel] {
        self.fallbacks
            .as_ref()
            .map_or(&[], fallback::Fallbacks::models)
    }

    /// A connection that may answer without prices for its model, so a cost limit cannot cover
    /// its requests. The message names its model and connection.
    pub fn unpriced(&self) -> Option<String> {
        std::iter::once(self)
            .chain(self.fallback_models())
            .find(|model| model.prices().is_none())
            .map(|model| {
                format!(
                    "model {:?} on connection {:?}",
                    model.configuration.model, model.connection
                )
            })
    }

    /// True when every connection that may answer is on this machine.
    pub fn is_local(&self) -> bool {
        loopback(&self.destination) && self.fallback_models().iter().all(HttpModel::is_local)
    }

    pub fn has_tools(&self) -> bool {
        self.configuration.calls_tools()
    }

    pub fn model_name(&self) -> &str {
        &self.configuration.model
    }

    /// False when the connection entry says the model does not take pictures.
    pub fn accepts_images(&self) -> bool {
        self.configuration.images != Some(false)
    }

    pub fn media_refusal(&self, media_type: &str) -> Option<MediaRefusal> {
        self.configuration.media_refusal(media_type)
    }

    pub fn context_window(&self) -> usize {
        self.configuration.window()
    }

    pub async fn models(&self) -> Result<Vec<(String, String, Option<usize>)>> {
        if let Some(account) = self.account.as_ref() {
            return account.models().await;
        }
        let mut entries = self.discover_models().await.unwrap_or_default();
        if !entries
            .iter()
            .any(|(id, _, _)| id == &self.configuration.model)
        {
            entries.insert(
                0,
                (
                    self.configuration.model.clone(),
                    self.configuration.model.clone(),
                    self.configuration.context_window,
                ),
            );
        }
        Ok(entries)
    }

    pub async fn discover_models(&self) -> Result<Vec<(String, String, Option<usize>)>> {
        if let Some(account) = self.account.as_ref() {
            return account.models().await;
        }
        let mut url = self.destination.clone();
        let path = format!("{}/models", url.path().trim_end_matches('/'));
        url.set_path(&path);
        let request = self.authorize(self.client.get(url), self.credential.as_deref());
        catalog::fetch(request, self.configuration.kind).await
    }
    pub fn scope(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(format!(
            "{:?}\n{}\n{}\n",
            self.configuration.kind, self.destination, self.configuration.model
        ));
        if let Some(secret) = self.credential.as_ref() {
            hash.update(secret.as_bytes());
        }
        for (name, value) in &self.headers {
            hash.update(format!("{name}\n").as_bytes());
            hash.update(value.as_bytes());
        }
        if !self.configuration.body.is_empty() {
            hash.update(serde_json::to_vec(&self.configuration.body).unwrap_or_default());
        }
        if let Some(account) = self.account.as_ref() {
            hash.update(account.id().as_bytes());
        }
        for model in self.fallback_models() {
            hash.update(model.scope().as_bytes());
        }
        format!("{:x}", hash.finalize())
    }

    fn request(
        &self,
        inference: Inference<'_>,
        credential: Option<&str>,
    ) -> Result<RequestBuilder> {
        let (suffix, body) = wire::request(&self.configuration, inference)?;
        let mut destination = self.destination.clone();
        let path = format!("{}/{}", destination.path().trim_end_matches('/'), suffix);
        destination.set_path(&path);
        if self.configuration.kind == ProviderKind::Gemini {
            destination.query_pairs_mut().append_pair("alt", "sse");
        }
        let accept = if wire::Protocol::from(self.configuration.kind) == wire::Protocol::Responses {
            "text/event-stream, application/json;q=0.9"
        } else {
            "text/event-stream"
        };
        let request = self
            .client
            .post(destination)
            .header(header::ACCEPT, accept)
            .json(&body);
        Ok(self.authorize(request, credential))
    }

    /// Adds the connection's own headers and its credential. Settings validation keeps the
    /// two from naming the same header.
    fn authorize(&self, request: RequestBuilder, credential: Option<&str>) -> RequestBuilder {
        let mut request = request.headers(self.headers.clone());
        if self.configuration.kind == ProviderKind::Anthropic {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(secret) = credential {
            request = match self.configuration.kind {
                ProviderKind::OpenaiResponses
                | ProviderKind::ChatgptOauth
                | ProviderKind::Openrouter
                | ProviderKind::OpenaiCompatible => request.bearer_auth(secret),
                ProviderKind::Anthropic => request.header("x-api-key", secret),
                ProviderKind::Gemini => {
                    match self.account.as_ref().and_then(Connection::quota_project) {
                        Some(project) => request
                            .bearer_auth(secret)
                            .header("x-goog-user-project", project),
                        None => request.header("x-goog-api-key", secret),
                    }
                }
            };
        }
        request
    }
}

#[async_trait]
impl Model for HttpModel {
    fn label(&self) -> &str {
        &self.label
    }

    fn prices(&self) -> Option<TokenPrices> {
        self.configuration
            .pricing
            .get(&self.configuration.model)
            .copied()
    }

    async fn generate(
        &self,
        inference: Inference<'_>,
        emit: ModelSink<'_>,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        match &self.fallbacks {
            Some(fallbacks) => fallbacks.generate(self, inference, emit, cancel).await,
            None => self.answer(inference, emit, cancel).await,
        }
    }
}

impl HttpModel {
    /// Ask this connection alone, finishing with a schema request when the mode needs one.
    async fn answer(
        &self,
        inference: Inference<'_>,
        mut emit: ModelSink<'_>,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        let deferred = inference.output_schema.filter(|_| {
            self.configuration.structured_mode() == StructuredOutputMode::Final
                && !inference.tools.is_empty()
        });
        let Some(schema) = deferred else {
            return self.request_once(inference, emit, cancel).await;
        };
        // Leave the model free to call tools, and tell it the format its last reply needs.
        let instructions = format!(
            "{}\n\nWhen you have finished using tools, reply with only a JSON value that matches this JSON Schema. Add no other text and no code fence.\n{schema}",
            inference.instructions
        );
        let draft = self
            .request_once(
                Inference {
                    instructions: &instructions,
                    output_schema: None,
                    ..inference
                },
                Box::new(&mut emit),
                cancel.clone(),
            )
            .await?;
        if !draft.completion.calls.is_empty()
            || crate::output::matches_schema(schema, &draft.completion.text)
        {
            return Ok(draft);
        }
        // The answer is ready and only its form is wrong. Ask once more with the format
        // enforced and no tools, so the endpoint can constrain the whole reply.
        let mut history = inference.history.to_vec();
        if !draft.completion.text.trim().is_empty() {
            history.push(Message::Assistant {
                response: Completion {
                    text: draft.completion.text.clone(),
                    calls: Vec::new(),
                    usage: None,
                },
            });
        }
        history.push(Message::user("Give your final answer again as a JSON value that matches the required schema. Reply with the JSON only."));
        let mut reply = self
            .request_once(
                Inference {
                    history: &history,
                    tools: &[],
                    ..inference
                },
                emit,
                cancel,
            )
            .await
            .map_err(|error| match error.downcast::<ModelUnavailable>() {
                // The first request already produced output, so this is no longer retried.
                Ok(unavailable) => anyhow::anyhow!("{unavailable}"),
                Err(error) => error,
            })?;
        reply.completion.usage = match (draft.completion.usage, reply.completion.usage) {
            (Some(first), Some(second)) => Some(Usage {
                input_tokens: first.input_tokens.saturating_add(second.input_tokens),
                output_tokens: first.output_tokens.saturating_add(second.output_tokens),
                cache_read_tokens: first
                    .cache_read_tokens
                    .saturating_add(second.cache_read_tokens),
                cache_write_tokens: first
                    .cache_write_tokens
                    .saturating_add(second.cache_write_tokens),
            }),
            (first, second) => first.or(second),
        };
        Ok(reply)
    }

    /// Send one request and decode its reply.
    async fn request_once(
        &self,
        inference: Inference<'_>,
        mut emit: ModelSink<'_>,
        cancel: CancellationToken,
    ) -> Result<ModelReply> {
        let kind = self.configuration.kind;
        let token = if let Some(account) = self.account.as_ref() {
            Some(account.access_token().await?)
        } else {
            None
        };
        let credential = token.as_deref().or(self.credential.as_deref());
        let secrets: Vec<&str> = credential
            .into_iter()
            .chain(self.header_secrets.iter().map(String::as_str))
            .collect();
        let secrets = secrets.as_slice();
        let structured = inference.output_schema.is_some();
        let request = self.request(inference, credential)?;
        let idle = self.configuration.idle_timeout();
        // Until a frame arrives the provider has produced nothing, so silence is transient.
        let silent = |stage: &str| {
            ModelUnavailable::new(
                format!("model endpoint {stage} for {} seconds", idle.as_secs()),
                None,
            )
        };
        let response = tokio::select! {
            _ = cancel.cancelled() => bail!("model request cancelled"),
            response = timeout(idle, request.send()) => response
                .map_err(|_| silent("did not answer"))?
                .map_err(response::transport_error)?,
        };
        let status = response.status();
        if kind == ProviderKind::ChatgptOauth && status == reqwest::StatusCode::UNAUTHORIZED {
            bail!("ChatGPT did not accept the saved session. Reconnect with alsvth auth login");
        }
        let protocol = wire::Protocol::from(kind);
        if !status.is_success() {
            return Err(response::rejected(response, protocol, &cancel).await);
        }
        let origin = response::Description::new(&response, secrets);
        let is_responses = protocol == wire::Protocol::Responses;
        let mut stream = response.bytes_stream();
        let (format, prefetched) = timeout(
            idle,
            response::format(&mut stream, &origin, is_responses, &cancel),
        )
        .await
        .map_err(|_| silent("sent no data"))??;
        let mut stream = stream::iter(prefetched.into_iter().map(Ok)).chain(stream);
        if format == response::Format::Json {
            let reply =
                response::completed_responses(stream, &origin, &cancel, secrets, structured)
                    .await?;
            let reply = clean_reply(reply, secrets, structured)?;
            if !reply.reasoning_summary.is_empty() {
                emit(ModelDelta::ReasoningSummary(&reply.reasoning_summary));
            }
            if !reply.completion.text.is_empty() {
                emit(ModelDelta::Text(&reply.completion.text));
            }
            return Ok(reply);
        }
        let mut sse = Sse::default();
        let mut decoder = wire::Decoder::new(kind, structured);
        let mut sink = RedactingSink::new(emit, secrets);
        let mut read = 0;
        let mut framed = false;
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => bail!("model request cancelled"),
                chunk = timeout(idle, stream.next()) => chunk,
            };
            let chunk = match chunk {
                Ok(Some(Ok(chunk))) => chunk,
                Ok(None) if framed => break,
                Ok(None) => {
                    return Err(ModelUnavailable::new(
                        format!("model stream ended before any data ({origin})"),
                        None,
                    )
                    .into());
                }
                Ok(Some(Err(_))) if !framed => {
                    return Err(ModelUnavailable::new(
                        "model stream disconnected before any data",
                        None,
                    )
                    .into());
                }
                // Nothing has been shown or used yet, so another attempt loses nothing.
                Ok(Some(Err(_))) if decoder.silent() => {
                    return Err(ModelUnavailable::new(
                        "model stream disconnected before any output",
                        None,
                    )
                    .into());
                }
                Ok(Some(Err(error))) => return Err(error).context("model stream disconnected"),
                Err(_) if !framed || decoder.silent() => {
                    return Err(silent("sent no output").into());
                }
                Err(_) => bail!("model stream stalled for {} seconds", idle.as_secs()),
            };
            read += chunk.len();
            ensure!(
                read <= MAX_STREAM_BYTES,
                "model stream exceeded {MAX_STREAM_BYTES} bytes"
            );
            for data in sse.feed(&chunk)? {
                framed = true;
                if data == "[DONE]" {
                    decoder.done();
                } else {
                    let value: Value = serde_json::from_str(&data)
                        .map_err(|_| anyhow::anyhow!("invalid model stream frame"))?;
                    decoder.push(&value, |delta| sink.send(delta))?;
                }
                if decoder.can_finish() {
                    if decoder.silent() {
                        return Err(ModelUnavailable::new(
                            format!("model returned an empty response ({origin})"),
                            None,
                        )
                        .into());
                    }
                    let reply = decoder.finish()?;
                    sink.finish();
                    return clean_reply(reply, secrets, structured);
                }
            }
        }
        if decoder.silent() {
            return Err(ModelUnavailable::new(
                format!("model stream ended before any output ({origin})"),
                None,
            )
            .into());
        }
        let reply = decoder
            .finish()
            .map_err(|error| anyhow::anyhow!("{error} ({origin})"))?;
        sink.finish();
        clean_reply(reply, secrets, structured)
    }
}

/// Checks that a connection's `body` fields add to its requests without replacing what they hold.
pub(crate) fn check_body(config: &ProviderConfig) -> Result<()> {
    wire::check_body(config)
}

pub fn endpoint(config: &ProviderConfig) -> Result<Url> {
    let fallback = match config.kind {
        ProviderKind::OpenaiResponses | ProviderKind::ChatgptOauth => "https://api.openai.com/v1",
        ProviderKind::Openrouter => openrouter::INFERENCE_URL,
        ProviderKind::Anthropic => "https://api.anthropic.com/v1",
        ProviderKind::Gemini => "https://generativelanguage.googleapis.com/v1beta",
        ProviderKind::OpenaiCompatible => "",
    };
    let url = Url::parse(config.base_url.as_deref().unwrap_or(fallback))
        .map_err(|_| anyhow::anyhow!("provider base_url must be an absolute URL"))?;
    ensure!(
        url.host().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "provider URL must have a host and no credentials, query or fragment"
    );
    ensure!(
        url.scheme() == "https" || (url.scheme() == "http" && loopback(&url)),
        "provider URL must use HTTPS or an explicit HTTP loopback IP"
    );
    Ok(url)
}

fn loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => IpAddr::V4(ip).is_loopback(),
        Some(Host::Ipv6(ip)) => IpAddr::V6(ip).is_loopback(),
        _ => false,
    }
}

#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: String,
    started: bool,
}

impl Sse {
    fn feed(&mut self, mut chunk: &[u8]) -> Result<Vec<String>> {
        let mut frames = Vec::new();
        while let Some(split) = chunk.iter().position(|byte| *byte == b'\n') {
            self.line.extend_from_slice(&chunk[..split]);
            ensure!(
                self.line.len() <= MAX_FRAME_BYTES,
                "model stream line too large"
            );
            let bytes = if self.started {
                &self.line
            } else {
                self.started = true;
                response::without_bom(&self.line)
            };
            let line = std::str::from_utf8(bytes)?.trim_end_matches('\r');
            if line.is_empty() {
                if !self.data.is_empty() {
                    frames.push(std::mem::take(&mut self.data));
                }
            } else if let Some(data) = line.strip_prefix("data:") {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(data.strip_prefix(' ').unwrap_or(data));
                ensure!(
                    self.data.len() <= MAX_FRAME_BYTES,
                    "model stream frame too large"
                );
            }
            self.line.clear();
            chunk = &chunk[split + 1..];
        }
        self.line.extend_from_slice(chunk);
        ensure!(
            self.line.len() <= MAX_FRAME_BYTES,
            "model stream line too large"
        );
        Ok(frames)
    }
}
