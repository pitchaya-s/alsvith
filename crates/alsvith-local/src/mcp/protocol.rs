use std::{sync::Arc, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Response, StatusCode,
    header::{HeaderMap, HeaderValue},
};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    headers::encode_value,
    http::{self, Http, PROTOCOL_VERSION, SESSION_ID},
    notifications::{CatalogEpoch, ToolListChanges},
    rpc::{self, Incoming, Outcome},
    stdio::Stdio,
    watch::{HttpToolWatch, WatchRequest},
};

const CURRENT_VERSION: &str = "2026-07-28";
const INITIALIZE_VERSION: &str = "2025-11-25";

#[derive(Clone)]
pub(super) struct Connection {
    transport: Transport,
    mode: Mode,
    changes: Arc<ToolListChanges>,
    offers: Offers,
}

/// The server features a handshake declared.
#[derive(Clone, Copy, Default)]
pub(super) struct Offers {
    pub(super) tools: bool,
    pub(super) prompts: bool,
    pub(super) resources: bool,
}

#[derive(Clone)]
enum Transport {
    Http { io: Http, watch: Arc<HttpToolWatch> },
    Stdio { io: Stdio, destination: String },
}

#[derive(Clone)]
enum Mode {
    Current,
    Initialized {
        version: &'static str,
        session: Option<Arc<http::Session>>,
    },
}

pub(super) struct Request {
    id: String,
    pub(super) body: Value,
    pub(super) headers: HeaderMap,
}

impl Request {
    pub(super) fn id(&self) -> &str {
        &self.id
    }
}

pub(super) struct Reply {
    pub(super) http_status: Option<StatusCode>,
    pub(super) outcome: Result<Outcome>,
}

impl Reply {
    pub(super) fn into_result(self) -> Result<Value> {
        match (self.http_status, self.outcome) {
            (Some(status), Ok(Outcome::Error { code, .. })) => {
                bail!("MCP RPC error {code} (HTTP {})", status.as_u16());
            }
            (None, Ok(Outcome::Error { code, .. })) => bail!("MCP RPC error {code}"),
            (Some(status), _) if !status.is_success() => {
                bail!("MCP endpoint returned HTTP {}", status.as_u16());
            }
            (_, Ok(Outcome::Result(value))) => Ok(value),
            (_, Err(error)) => Err(error),
        }
    }
}

impl Connection {
    pub(super) async fn establish_http(http: Http, watch_tool_list: bool) -> Result<Self> {
        // Probe the current binding with a metadata-only request. The fallback
        // happens during discovery, before any tools/call can be prepared.
        let mut connection = Self {
            transport: Transport::Http {
                io: http,
                watch: Arc::default(),
            },
            mode: Mode::Current,
            changes: Arc::default(),
            offers: Offers::default(),
        };
        let discovery = connection.request("server/discover", None, json!({}), HeaderMap::new())?;
        let reply = connection
            .send(&discovery)
            .await
            .context("discover MCP server")?;
        let use_initialize = match &reply.outcome {
            Ok(Outcome::Error { code: -32022, data }) => data
                .as_ref()
                .and_then(|data| data.get("supported"))
                .and_then(Value::as_array)
                .is_some_and(|versions| {
                    versions
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|version| legacy_version(version).is_some())
                }),
            Ok(Outcome::Error {
                code: -32021 | -32020,
                ..
            }) => false,
            Ok(Outcome::Error { code: -32601, .. }) => true,
            _ => reply
                .http_status
                .is_some_and(|status| matches!(status.as_u16(), 400 | 404 | 405)),
        };
        if use_initialize {
            connection.initialize(watch_tool_list).await?;
        } else {
            let discovery = reply.into_result().context("discover MCP server")?;
            require_complete(&discovery, true)?;
            ensure!(
                discovery
                    .get("supportedVersions")
                    .and_then(Value::as_array)
                    .is_some_and(|versions| versions
                        .iter()
                        .any(|version| version.as_str() == Some(CURRENT_VERSION))),
                "MCP server discovery did not confirm the protocol version"
            );
            connection.offers = offers(&discovery)?;
            connection.changes.configure(&discovery, watch_tool_list);
        }
        Ok(connection)
    }

    pub(super) async fn establish_stdio(
        io: Stdio,
        destination: String,
        changes: Arc<ToolListChanges>,
        watch_tool_list: bool,
    ) -> Result<Self> {
        let mut connection = Self {
            transport: Transport::Stdio { io, destination },
            mode: Mode::Initialized {
                version: INITIALIZE_VERSION,
                session: None,
            },
            changes,
            offers: Offers::default(),
        };
        connection.initialize(watch_tool_list).await?;
        Ok(connection)
    }

    async fn initialize(&mut self, watch_tool_list: bool) -> Result<()> {
        let request = build_request(
            "initialize",
            json!({
                "protocolVersion": INITIALIZE_VERSION,
                "capabilities": {},
                "clientInfo": client_info()
            }),
            HeaderMap::new(),
        );
        let (reply, session) = match &self.transport {
            Transport::Http { io, .. } => {
                let response = io
                    .post(&request.body, request.headers)
                    .await
                    .context("initialize MCP server")?;
                let status = response.status();
                let session = if status.is_success() {
                    http::session_id(&response)?
                } else {
                    None
                };
                let outcome = receive_http(response, &request.id, None).await;
                (
                    Reply {
                        http_status: Some(status),
                        outcome,
                    },
                    session,
                )
            }
            Transport::Stdio { io, .. } => (
                Reply {
                    http_status: None,
                    outcome: io.send(&request.id, &request.body).await,
                },
                None,
            ),
        };
        let initialized = reply.into_result().context("initialize MCP server")?;
        let version = initialized
            .get("protocolVersion")
            .and_then(Value::as_str)
            .and_then(legacy_version)
            .context("MCP server selected an unsupported initialization protocol version")?;
        self.offers = offers(&initialized)?;
        self.changes.configure(&initialized, watch_tool_list);
        self.mode = Mode::Initialized {
            version,
            session: session.map(|id| Arc::new(http::Session::new(id))),
        };
        self.notify(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))
            .await
            .context("acknowledge MCP initialization")
    }

    pub(super) fn destination(&self) -> &str {
        match &self.transport {
            Transport::Http { io, .. } => io.destination(),
            Transport::Stdio { destination, .. } => destination,
        }
    }

    pub(super) fn is_open(&self) -> bool {
        match &self.transport {
            Transport::Http { .. } => self.http_session().is_none_or(http::Session::is_open),
            Transport::Stdio { io, .. } => io.is_open(),
        }
    }

    pub(super) fn is_current(&self) -> bool {
        matches!(self.mode, Mode::Current)
    }

    pub(super) fn offers(&self) -> Offers {
        self.offers
    }

    pub(super) fn catalog_generation(&self) -> u64 {
        self.changes.generation()
    }

    pub(super) fn catalog_epoch(&self) -> CatalogEpoch {
        self.changes.epoch()
    }

    pub(super) fn watch_start_pending(&self) -> bool {
        self.changes.enabled()
            && self.is_open()
            && matches!(&self.transport, Transport::Http { watch, .. } if watch.can_start())
    }

    pub(super) fn watch_tools(&self, timeout: Duration) -> Result<()> {
        if self.changes.enabled()
            && self.is_open()
            && let Transport::Http { io, watch } = &self.transport
        {
            watch.start(io, &self.changes, timeout, || match &self.mode {
                Mode::Current => Ok(WatchRequest::Subscription(self.request(
                    "subscriptions/listen",
                    None,
                    json!({"notifications": {"toolsListChanged": true}}),
                    HeaderMap::new(),
                )?)),
                Mode::Initialized { session, .. } => Ok(WatchRequest::Direct {
                    headers: self.headers(),
                    session: session.clone(),
                }),
            })?;
        }
        Ok(())
    }

    pub(super) fn protocol_version(&self) -> &'static str {
        match self.mode {
            Mode::Current => CURRENT_VERSION,
            Mode::Initialized { version, .. } => version,
        }
    }

    pub(super) fn request(
        &self,
        method: &'static str,
        name: Option<&str>,
        mut params: Value,
        mut headers: HeaderMap,
    ) -> Result<Request> {
        headers.extend(self.headers());
        if self.is_current() {
            headers.insert("mcp-method", HeaderValue::from_static(method));
            if let Some(name) = name {
                headers.insert("mcp-name", encode_value(name)?);
            }
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": CURRENT_VERSION,
                "io.modelcontextprotocol/clientInfo": client_info(),
                "io.modelcontextprotocol/clientCapabilities": {}
            });
        }
        Ok(build_request(method, params, headers))
    }

    pub(super) async fn send(&self, request: &Request) -> Result<Reply> {
        match &self.transport {
            Transport::Http { io, .. } => {
                let response = self
                    .post(io, &request.body, request.headers.clone())
                    .await?;
                let status = response.status();
                let outcome = if status.is_redirection() {
                    Err(anyhow::anyhow!("MCP endpoint returned a redirect"))
                } else {
                    let changes = (!self.is_current()).then_some(self.changes.as_ref());
                    receive_http(response, &request.id, changes).await
                };
                Ok(Reply {
                    http_status: Some(status),
                    outcome,
                })
            }
            Transport::Stdio { io, .. } => Ok(Reply {
                http_status: None,
                outcome: io.send(&request.id, &request.body).await,
            }),
        }
    }

    pub(super) async fn cancel(&self, id: &str) -> Result<()> {
        // Dropping the response stream is the cancellation signal in the
        // current binding. Initialized servers use an explicit notification.
        if self.is_current() || !self.is_open() {
            return Ok(());
        }
        self.notify(&json!({
            "jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": id}
        }))
        .await
    }

    async fn notify(&self, notification: &Value) -> Result<()> {
        match &self.transport {
            Transport::Http { io, .. } => {
                let response = self.post(io, notification, self.headers()).await?;
                ensure!(
                    response.status() == StatusCode::ACCEPTED,
                    "MCP notification returned HTTP {}",
                    response.status().as_u16()
                );
                Ok(())
            }
            Transport::Stdio { io, .. } => io.notify(notification).await,
        }
    }

    async fn post(&self, http: &Http, body: &Value, headers: HeaderMap) -> Result<Response> {
        let response = http.post(body, headers).await?;
        if let Some(session) = self.http_session() {
            // A later discovery can negotiate a new session. The caller still settles
            // the original request's outcome, including possible remote effects.
            session.check(response.status())?;
        }
        Ok(response)
    }

    fn http_session(&self) -> Option<&http::Session> {
        match &self.mode {
            Mode::Initialized { session, .. } => session.as_deref(),
            Mode::Current => None,
        }
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            PROTOCOL_VERSION,
            HeaderValue::from_static(self.protocol_version()),
        );
        if let Some(session) = self.http_session() {
            headers.insert(SESSION_ID, session.id.clone());
        }
        headers
    }
}

pub(super) fn require_complete(result: &Value, current: bool) -> Result<()> {
    ensure!(result.is_object(), "invalid MCP result");
    if result.get("inputRequests").is_some()
        || result.get("requestState").is_some()
        || result.get("resultType").and_then(Value::as_str) == Some("input_required")
    {
        bail!("MCP server requested an unsupported client interaction");
    }
    match result.get("resultType") {
        Some(value) if value.as_str() == Some("complete") => Ok(()),
        None if !current => Ok(()),
        _ => bail!("MCP response did not report a complete result"),
    }
}

fn offers(result: &Value) -> Result<Offers> {
    let declared = |name: &str| {
        result
            .get("capabilities")
            .and_then(|capabilities| capabilities.get(name))
            .is_some_and(Value::is_object)
    };
    let offers = Offers {
        tools: declared("tools"),
        prompts: declared("prompts"),
        resources: declared("resources"),
    };
    ensure!(
        offers.tools || offers.prompts || offers.resources,
        "MCP server declared none of the tools, prompts and resources capabilities"
    );
    Ok(offers)
}

fn client_info() -> Value {
    json!({"name": "alsvith", "version": "development"})
}

fn legacy_version(version: &str) -> Option<&'static str> {
    match version {
        INITIALIZE_VERSION => Some(INITIALIZE_VERSION),
        "2025-06-18" => Some("2025-06-18"),
        "2025-03-26" => Some("2025-03-26"),
        _ => None,
    }
}

fn build_request(method: &str, params: Value, headers: HeaderMap) -> Request {
    let id = Uuid::new_v4().to_string();
    let body = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
    Request { id, body, headers }
}

async fn receive_http(
    response: Response,
    id: &str,
    changes: Option<&ToolListChanges>,
) -> Result<Outcome> {
    http::read_reply(response, |bytes, stream| match rpc::decode(bytes)? {
        Incoming::Request {
            id: None, method, ..
        } if stream => {
            if let Some(changes) = changes {
                changes.observe(&method);
            }
            Ok(None)
        }
        Incoming::Request { .. } if stream => Ok(None),
        Incoming::Request { .. } => bail!("invalid MCP server message"),
        Incoming::Response {
            id: received,
            outcome,
        } if received.as_str() == Some(id) => Ok(Some(outcome)),
        Incoming::Response { .. } if stream => Ok(None),
        Incoming::Response { .. } => bail!("MCP JSON-RPC response ID did not match"),
    })
    .await
}
