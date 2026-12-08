use std::{
    net::SocketAddr,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use anyhow::{Result, bail, ensure};
use reqwest::{Client, RequestBuilder, Response, StatusCode, header};
use serde_json::Value;
use url::Url;

mod sse;

pub(super) use sse::EventStream;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_RESPONSE_BYTES: usize = 256 * 1024;

pub(super) const PROTOCOL_VERSION: &str = "mcp-protocol-version";
pub(super) const SESSION_ID: &str = "mcp-session-id";

#[derive(Clone)]
pub(super) struct Http {
    client: Client,
    endpoint: Url,
    authorization: Option<header::HeaderValue>,
}

impl Http {
    pub(super) fn new(
        endpoint: Url,
        credential: Option<&str>,
        headers: header::HeaderMap,
    ) -> Result<Self> {
        let mut client = Client::builder()
            .default_headers(headers)
            .redirect(reqwest::redirect::Policy::none())
            .referer(false)
            .no_proxy()
            .retry(reqwest::retry::never())
            .connect_timeout(CONNECT_TIMEOUT)
            .https_only(endpoint.scheme() == "https");
        if endpoint.scheme() == "http" && endpoint.host_str() == Some("localhost") {
            // A configured cleartext localhost endpoint never uses DNS or the hosts file.
            let port = endpoint
                .port_or_known_default()
                .expect("HTTP has a default port");
            client = client.resolve_to_addrs(
                "localhost",
                &[
                    SocketAddr::from(([127, 0, 0, 1], port)),
                    SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], port)),
                ],
            );
        }
        let authorization = credential.map(bearer_header).transpose()?;
        let client = client
            .build()
            .map_err(|_| anyhow::anyhow!("could not create MCP HTTP client"))?;
        Ok(Self {
            client,
            endpoint,
            authorization,
        })
    }

    pub(super) fn destination(&self) -> &str {
        self.endpoint.as_str()
    }

    pub(super) async fn post(&self, body: &Value, headers: header::HeaderMap) -> Result<Response> {
        let request = self
            .client
            .post(self.endpoint.clone())
            .headers(headers)
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(body);
        self.send(request).await
    }

    pub(super) async fn listen(&self, headers: header::HeaderMap) -> Result<Response> {
        let request = self
            .client
            .get(self.endpoint.clone())
            .headers(headers)
            .header(header::ACCEPT, "text/event-stream");
        self.send(request).await
    }

    async fn send(&self, mut request: RequestBuilder) -> Result<Response> {
        if let Some(authorization) = &self.authorization {
            request = request.header(header::AUTHORIZATION, authorization.clone());
        }
        request.send().await.map_err(|error| {
            if error.is_connect() {
                anyhow::anyhow!("could not connect to MCP endpoint")
            } else {
                anyhow::anyhow!("MCP HTTP request failed")
            }
        })
    }
}

pub(super) struct Session {
    pub(super) id: header::HeaderValue,
    expired: AtomicBool,
}

impl Session {
    pub(super) fn new(id: header::HeaderValue) -> Self {
        Self {
            id,
            expired: AtomicBool::new(false),
        }
    }

    pub(super) fn is_open(&self) -> bool {
        !self.expired.load(Ordering::Acquire)
    }

    pub(super) fn check(&self, status: StatusCode) -> Result<()> {
        if status == StatusCode::NOT_FOUND {
            self.expired.store(true, Ordering::Release);
            bail!("MCP HTTP session expired (HTTP 404)");
        }
        Ok(())
    }
}

fn bearer_header(token: &str) -> Result<header::HeaderValue> {
    // RFC 6750 b64token. In particular, reject whitespace and header delimiters.
    let unpadded = token.trim_end_matches('=');
    ensure!(
        !unpadded.is_empty()
            && token.len() <= 8192
            && unpadded
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-._~+/".contains(&byte)),
        "invalid MCP bearer credential"
    );
    let mut header = header::HeaderValue::from_str(&format!("Bearer {token}"))?;
    header.set_sensitive(true);
    Ok(header)
}

pub(super) fn session_id(response: &Response) -> Result<Option<header::HeaderValue>> {
    let mut headers = response.headers().get_all(SESSION_ID).iter();
    let Some(value) = headers.next() else {
        return Ok(None);
    };
    let bytes = value.as_bytes();
    ensure!(
        headers.next().is_none()
            && !bytes.is_empty()
            && bytes.len() <= 1024
            && bytes.iter().all(u8::is_ascii_graphic),
        "invalid MCP session ID"
    );
    let mut value = value.clone();
    value.set_sensitive(true);
    Ok(Some(value))
}

fn content_type(response: &Response) -> Result<&str> {
    let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
    let content_type = types
        .next()
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(';').next())
        .unwrap_or_default()
        .trim();
    ensure!(
        types.next().is_none(),
        "ambiguous MCP response content type"
    );
    Ok(content_type)
}

pub(super) fn is_event_stream(response: &Response) -> Result<bool> {
    Ok(content_type(response)?.eq_ignore_ascii_case("text/event-stream"))
}

pub(super) async fn read_reply<T>(
    mut response: Response,
    mut select: impl FnMut(&[u8], bool) -> Result<Option<T>>,
) -> Result<T> {
    let content_type = content_type(&response)?;
    let stream = content_type.eq_ignore_ascii_case("text/event-stream");
    ensure!(
        stream || content_type.eq_ignore_ascii_case("application/json"),
        "unsupported MCP response content type"
    );
    ensure!(
        response.content_length().unwrap_or(0) <= MAX_RESPONSE_BYTES as u64,
        "MCP response exceeds byte limit"
    );

    let mut total = 0;
    let mut body = Vec::new();
    let mut events = EventStream::default();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("MCP response read failed"))?
    {
        total += chunk.len();
        ensure!(
            total <= MAX_RESPONSE_BYTES,
            "MCP response exceeds byte limit"
        );
        if stream {
            if let Some(value) = events.push(&chunk, |data| select(data, true))? {
                return Ok(value);
            }
        } else {
            body.extend_from_slice(&chunk);
        }
    }
    if !stream && let Some(value) = select(&body, false)? {
        return Ok(value);
    }
    bail!("MCP response ended without a matching reply")
}
