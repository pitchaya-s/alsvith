use std::{
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use reqwest::{Response, StatusCode, header::HeaderMap};
use serde_json::Value;
use tokio::{
    task::AbortHandle,
    time::{Instant, timeout_at},
};

use super::{
    http::{self, EventStream, Http, Session},
    notifications::ToolListChanges,
    protocol::Request,
    rpc::{self, Incoming, Outcome},
};

const ACKNOWLEDGED: &str = "notifications/subscriptions/acknowledged";
const SUBSCRIPTION_ID: &str = "/_meta/io.modelcontextprotocol~1subscriptionId";
const MIN_RETRY: Duration = Duration::from_secs(1);

/// A connection owns at most one optional stream. The stream does not retain
/// the connection, and retries are driven by subsequent authorized work.
#[derive(Default)]
pub(super) struct HttpToolWatch {
    state: Mutex<State>,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Running(AbortHandle),
    Backoff {
        ended: Instant,
        delay: Duration,
    },
    Unsupported,
}

impl State {
    fn can_start(&self) -> bool {
        match self {
            Self::Idle => true,
            Self::Running(task) => task.is_finished(),
            Self::Backoff { ended, delay } => ended.elapsed() >= *delay,
            Self::Unsupported => false,
        }
    }
}

impl HttpToolWatch {
    pub(super) fn can_start(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .can_start()
    }

    pub(super) fn start(
        self: &Arc<Self>,
        http: &Http,
        changes: &Arc<ToolListChanges>,
        timeout: Duration,
        prepare: impl FnOnce() -> Result<WatchRequest>,
    ) -> Result<()> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if !state.can_start() {
            return Ok(());
        }
        let request = prepare()?;
        let owner = Arc::downgrade(self);
        let http = http.clone();
        let changes = changes.clone();
        let task = tokio::spawn(async move {
            let follow = watch(http, request, &changes, timeout).await;
            if let Some(owner) = owner.upgrade() {
                *owner.state.lock().unwrap_or_else(PoisonError::into_inner) = follow;
            }
        });
        *state = State::Running(task.abort_handle());
        Ok(())
    }
}

impl Drop for HttpToolWatch {
    fn drop(&mut self) {
        if let State::Running(task) = self.state.get_mut().unwrap_or_else(PoisonError::into_inner) {
            task.abort();
        }
    }
}

pub(super) enum WatchRequest {
    Direct {
        headers: HeaderMap,
        session: Option<Arc<Session>>,
    },
    Subscription(Request),
}

impl WatchRequest {
    async fn open(self, http: &Http) -> Result<Option<(Response, Listener)>> {
        let (response, subscription) = match self {
            Self::Direct { headers, session } => {
                let response = http.listen(headers).await?;
                if let Some(session) = session {
                    session.check(response.status())?;
                }
                if response.status() == StatusCode::METHOD_NOT_ALLOWED {
                    return Ok(None);
                }
                (response, None)
            }
            Self::Subscription(request) => {
                let id = request.id().to_owned();
                let response = http.post(&request.body, request.headers).await?;
                (response, Some(id))
            }
        };
        ensure!(
            response.status() == StatusCode::OK && http::is_event_stream(&response)?,
            "MCP tool list watch did not return an event stream"
        );
        Ok(Some((
            response,
            Listener {
                subscription,
                confirmed: false,
            },
        )))
    }
}

enum End {
    Closed,
    Unsupported,
}

async fn watch(
    http: Http,
    request: WatchRequest,
    changes: &ToolListChanges,
    timeout: Duration,
) -> State {
    let deadline = Instant::now() + timeout;
    let mut events = EventStream::default();
    let result = match timeout_at(deadline, request.open(&http)).await {
        Ok(Ok(None)) => End::Unsupported,
        Ok(Ok(Some((response, mut listener)))) => {
            if listener.subscription.is_none() {
                listener.confirm(changes);
            }
            let result = listener
                .read(response, &mut events, changes, deadline)
                .await;
            if listener.confirmed {
                changes.invalidate();
            }
            result.unwrap_or(End::Closed)
        }
        _ => End::Closed,
    };
    match result {
        End::Unsupported => State::Unsupported,
        End::Closed => State::Backoff {
            ended: Instant::now(),
            delay: events.retry().unwrap_or_default().max(MIN_RETRY),
        },
    }
}

struct Listener {
    subscription: Option<String>,
    confirmed: bool,
}

impl Listener {
    fn confirm(&mut self, changes: &ToolListChanges) {
        self.confirmed = true;
        changes.watch_confirmed();
    }

    async fn read(
        &mut self,
        mut response: Response,
        events: &mut EventStream,
        changes: &ToolListChanges,
        deadline: Instant,
    ) -> Result<End> {
        loop {
            let chunk = if self.confirmed {
                response.chunk().await
            } else {
                timeout_at(deadline, response.chunk())
                    .await
                    .context("MCP tool list subscription was not acknowledged")?
            };
            let Some(chunk) =
                chunk.map_err(|_| anyhow::anyhow!("MCP tool list watch read failed"))?
            else {
                return Ok(End::Closed);
            };
            if let Some(end) = events.push(&chunk, |message| self.receive(message, changes))? {
                return Ok(end);
            }
        }
    }

    fn receive(&mut self, bytes: &[u8], changes: &ToolListChanges) -> Result<Option<End>> {
        match rpc::decode(bytes)? {
            Incoming::Request {
                id: None,
                method,
                params,
            } => {
                if let Some(id) = &self.subscription {
                    let params = params.as_ref().unwrap_or(&Value::Null);
                    if params.pointer(SUBSCRIPTION_ID).and_then(Value::as_str) != Some(id) {
                        return Ok(None);
                    }
                    if !self.confirmed {
                        if method != ACKNOWLEDGED {
                            return Ok(None);
                        }
                        if params.pointer("/notifications/toolsListChanged")
                            != Some(&Value::Bool(true))
                        {
                            return Ok(Some(End::Unsupported));
                        }
                        self.confirm(changes);
                        return Ok(None);
                    }
                }
                changes.observe(&method);
            }
            Incoming::Response { id, outcome }
                if self
                    .subscription
                    .as_deref()
                    .is_some_and(|expected| id.as_str() == Some(expected)) =>
            {
                return Ok(Some(match outcome {
                    Outcome::Error { code: -32601, .. } => End::Unsupported,
                    _ => End::Closed,
                }));
            }
            _ => {}
        }
        Ok(None)
    }
}
