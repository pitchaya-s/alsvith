use std::{
    fmt,
    time::{Duration, SystemTime},
};

use alsvith_core::{ModelContextOverflow, ModelReply, ModelUnavailable};
use anyhow::{Context, Result, bail, ensure};
use futures_util::{Stream, StreamExt};
use reqwest::{Response, StatusCode, header};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::wire::{Protocol, context_overflow};

const MAX_JSON_BYTES: usize = 2 * 1024 * 1024;
const MAX_PROBE_BYTES: usize = 4 * 1024;
const MAX_ERROR_BYTES: usize = 16 * 1024;
const UTF8_BOM: &[u8] = b"\xef\xbb\xbf";
const SSE_FIELDS: &[&[u8]] = &[b"data:", b"event:", b"id:", b"retry:", b":"];

pub(super) struct Description {
    status: StatusCode,
    media_type: Option<String>,
    request_id: Option<String>,
}

impl Description {
    pub(super) fn new(response: &Response, credential: Option<&str>) -> Self {
        let headers = response.headers();
        let media_type = headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| safe_token(value.split(';').next()?.trim(), credential))
            .filter(|value| {
                value.split_once('/').is_some_and(|(ty, sub)| {
                    !ty.is_empty() && !sub.is_empty() && !sub.contains('/')
                })
            })
            .map(str::to_ascii_lowercase);
        let request_id = headers
            .get("x-request-id")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| safe_token(value, credential))
            .map(str::to_owned);
        Self {
            status: response.status(),
            media_type,
            request_id,
        }
    }

    fn is_event_stream(&self) -> bool {
        self.media_type.as_deref() == Some("text/event-stream")
    }

    fn is_json(&self) -> bool {
        self.media_type.as_deref().is_some_and(|value| {
            value == "application/json"
                || (value.starts_with("application/") && value.ends_with("+json"))
        })
    }
}

impl fmt::Display for Description {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "HTTP {}, content type {}",
            self.status.as_u16(),
            self.media_type.as_deref().unwrap_or("missing or invalid")
        )?;
        if let Some(id) = &self.request_id {
            write!(out, ", request {id}")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Format {
    EventStream,
    Json,
}

pub(super) async fn format<B: AsRef<[u8]>>(
    stream: &mut (impl Stream<Item = reqwest::Result<B>> + Unpin),
    origin: &Description,
    responses: bool,
    cancel: &CancellationToken,
) -> Result<(Format, Vec<B>)> {
    if origin.is_event_stream() {
        return Ok((Format::EventStream, Vec::new()));
    }
    if responses && origin.is_json() {
        return Ok((Format::Json, Vec::new()));
    }
    if responses
        && matches!(
            origin.media_type.as_deref(),
            None | Some("application/octet-stream" | "text/plain")
        )
    {
        let mut prefix = Vec::new();
        let mut prefetched = Vec::new();
        while prefix.len() < MAX_PROBE_BYTES {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => bail!("model request cancelled"),
                chunk = stream.next() => chunk,
            };
            let Some(chunk) = chunk else {
                ensure!(
                    !prefix.is_empty(),
                    "model endpoint returned an empty body ({origin})"
                );
                break;
            };
            let chunk = chunk.with_context(|| format!("model response disconnected ({origin})"))?;
            let bytes = chunk.as_ref();
            if bytes.is_empty() {
                continue;
            }
            prefix.extend_from_slice(&bytes[..bytes.len().min(MAX_PROBE_BYTES - prefix.len())]);
            prefetched.push(chunk);
            let sample = without_bom(&prefix).trim_ascii_start();
            if sample.starts_with(b"{") {
                return Ok((Format::Json, prefetched));
            }
            if SSE_FIELDS.iter().any(|field| sample.starts_with(field)) {
                return Ok((Format::EventStream, prefetched));
            }
            if !UTF8_BOM.starts_with(sample)
                && !SSE_FIELDS.iter().any(|field| field.starts_with(sample))
            {
                break;
            }
        }
    }
    bail!("model endpoint returned an unsupported response format ({origin})")
}

pub(super) fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(UTF8_BOM).unwrap_or(bytes)
}

pub(super) async fn completed_responses<B: AsRef<[u8]>>(
    mut response: impl Stream<Item = reqwest::Result<B>> + Unpin,
    origin: &Description,
    cancel: &CancellationToken,
    credential: Option<&str>,
    structured: bool,
) -> Result<ModelReply> {
    let result = async {
        let mut body = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => bail!("model request cancelled"),
                chunk = response.next() => chunk,
            };
            let Some(chunk) = chunk else { break };
            let chunk = chunk.context("model JSON response disconnected")?;
            let chunk = chunk.as_ref();
            ensure!(
                body.len() + chunk.len() <= MAX_JSON_BYTES,
                "model JSON response exceeds the size limit"
            );
            body.extend_from_slice(chunk);
        }
        let payload: Value = serde_json::from_slice(without_bom(&body))
            .map_err(|_| anyhow::anyhow!("model endpoint returned invalid JSON"))?;
        if let Some(error) = payload.get("error").filter(|value| !value.is_null()) {
            if context_overflow(Protocol::Responses, error) {
                return Err(ModelContextOverflow.into());
            }
            let mut diagnostic =
                String::from("model endpoint returned a JSON error instead of SSE");
            if let Some(code) = error["code"]
                .as_str()
                .and_then(|value| safe_token(value, credential))
            {
                diagnostic.push_str(&format!(" · {code}"));
            }
            if let Some(param) = error["param"]
                .as_str()
                .and_then(|value| safe_token(value, credential))
            {
                diagnostic.push_str(&format!(" · parameter {param}"));
            }
            bail!("{diagnostic}");
        }
        if payload.get("detail").is_some() {
            bail!("model endpoint returned a provider diagnostic instead of SSE");
        }
        ensure!(
            payload["object"] == "response",
            "model endpoint returned unexpected JSON instead of SSE"
        );
        super::wire::completed_responses(&payload, structured)
    }
    .await;
    result.map_err(|error| {
        if error.is::<ModelContextOverflow>() {
            error
        } else {
            anyhow::anyhow!("{error} ({origin})")
        }
    })
}

fn safe_token<'a>(value: &'a str, credential: Option<&str>) -> Option<&'a str> {
    (!value.is_empty()
        && value.len() <= 120
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"/.+_-".contains(&byte))
        && credential.is_none_or(|secret| !value.contains(secret)))
    .then_some(value)
}

pub(super) fn transport_error(error: reqwest::Error) -> anyhow::Error {
    if error.is_timeout() {
        ModelUnavailable::new("model request timed out before opening a stream", None).into()
    } else if error.is_connect() {
        ModelUnavailable::new("could not connect to the model endpoint", None).into()
    } else {
        anyhow::anyhow!("model request failed before opening a stream")
    }
}

pub(super) async fn rejected(
    response: Response,
    protocol: Protocol,
    cancel: &CancellationToken,
) -> anyhow::Error {
    let status = response.status();
    let fallback = http_error(status, response.headers());
    if !matches!(
        status,
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
    ) {
        return fallback;
    }
    let overflow = async {
        let mut stream = response.bytes_stream();
        let mut body = Vec::new();
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else { return false };
            if body.len() + chunk.len() > MAX_ERROR_BYTES {
                return false;
            }
            body.extend_from_slice(&chunk);
        }
        serde_json::from_slice::<Value>(without_bom(&body))
            .is_ok_and(|payload| context_overflow(protocol, &payload["error"]))
    };
    tokio::select! {
        _ = cancel.cancelled() => anyhow::anyhow!("model request cancelled"),
        result = tokio::time::timeout(Duration::from_secs(2), overflow) => {
            if result == Ok(true) { ModelContextOverflow.into() } else { fallback }
        }
    }
}

fn http_error(status: StatusCode, headers: &header::HeaderMap) -> anyhow::Error {
    let reason = format!("model endpoint returned HTTP {status}");
    if transient(status) {
        let delay = headers
            .get(header::RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(retry_after);
        ModelUnavailable::new(reason, delay).into()
    } else {
        anyhow::anyhow!("{reason}")
    }
}

/// Statuses that report a busy or failing service, not a problem with the request.
///
/// This covers timeouts and lock conflicts, rate limits, and server errors including the
/// overload and edge-proxy codes above 504. A server that lacks the feature will not gain it.
fn transient(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::REQUEST_TIMEOUT
            | StatusCode::CONFLICT
            | StatusCode::TOO_EARLY
            | StatusCode::TOO_MANY_REQUESTS
    ) || (status.is_server_error()
        && !matches!(
            status,
            StatusCode::NOT_IMPLEMENTED | StatusCode::HTTP_VERSION_NOT_SUPPORTED
        ))
}

fn retry_after(value: &str) -> Option<Duration> {
    value
        .parse::<u64>()
        .map(Duration::from_secs)
        .ok()
        .or_else(|| {
            let date = httpdate::parse_http_date(value).ok()?;
            Some(date.duration_since(SystemTime::now()).unwrap_or_default())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_after_applies_only_to_transient_responses() {
        let mut headers = header::HeaderMap::new();
        headers.insert(header::RETRY_AFTER, header::HeaderValue::from_static("12"));
        let transient = http_error(StatusCode::TOO_MANY_REQUESTS, &headers);
        assert_eq!(
            transient
                .downcast_ref::<ModelUnavailable>()
                .unwrap()
                .retry_after(),
            Some(Duration::from_secs(12))
        );
        let forbidden = http_error(StatusCode::FORBIDDEN, &headers);
        assert!(forbidden.downcast_ref::<ModelUnavailable>().is_none());
    }

    #[test]
    fn busy_and_failing_services_are_transient_and_request_problems_are_not() {
        let retried = |code: u16| {
            http_error(
                StatusCode::from_u16(code).unwrap(),
                &header::HeaderMap::new(),
            )
            .downcast_ref::<ModelUnavailable>()
            .is_some()
        };
        for code in [408, 409, 425, 429, 500, 502, 503, 504, 520, 522, 524, 529] {
            assert!(retried(code), "HTTP {code} should be retried");
        }
        for code in [400, 401, 402, 403, 404, 413, 422, 501, 505] {
            assert!(!retried(code), "HTTP {code} should not be retried");
        }
    }
}
