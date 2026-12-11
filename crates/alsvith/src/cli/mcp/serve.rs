//! `alsvth mcp serve`: Alsvith as an MCP server on standard input and output, so another
//! agent or MCP client can hand it a task.
//!
//! The server speaks the `initialize` handshake of the 2025 protocol versions. It answers
//! `server/discover` with an error, which tells a newer client to fall back to that handshake.

use std::{
    collections::{HashMap, hash_map::Entry},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use agent_client_protocol::schema::ElicitationAction;
use alsvith_core::{
    Decision, Event, EventBody, Review, Reviewer,
    question::{QuestionRequest, QuestionResponse},
};
use alsvith_local::{
    engine::{Invocation, Options, RunSignals},
    session::RequestStatus,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    cli::{acp::questions, build::VERSION},
    load_for_delivery, review_text, safe_text,
};

/// Protocol versions with the `initialize` handshake, newest first.
const VERSIONS: [&str; 3] = ["2025-11-25", "2025-06-18", "2025-03-26"];
const TOOL: &str = "alsvith";
/// How long a review waits for the client's answer before the action counts as unreviewed.
const REVIEW_SECONDS: u64 = 30 * 60;
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

pub(crate) async fn serve(config: PathBuf, data: PathBuf, options: Options) -> Result<()> {
    let (out, mut outgoing) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = outgoing.recv().await {
            let mut line = message.to_string().into_bytes();
            line.push(b'\n');
            if stdout.write_all(&line).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });
    let server = Arc::new(Server {
        config,
        data,
        options,
        out,
        state: Mutex::default(),
        next_id: AtomicU64::new(1),
    });
    let mut calls = JoinSet::new();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(message) => server.receive(message, &mut calls),
            Err(_) => server.send(error(Value::Null, PARSE_ERROR, "the line is not JSON")),
        }
        while calls.try_join_next().is_some() {}
    }
    // The client is gone, so nobody waits for the answers: stop the turns at a safe point.
    server.cancel_all();
    while calls.join_next().await.is_some() {}
    drop(server);
    let _ = writer.await;
    Ok(())
}

struct Server {
    config: PathBuf,
    data: PathBuf,
    options: Options,
    out: mpsc::UnboundedSender<Value>,
    state: Mutex<State>,
    next_id: AtomicU64,
}

#[derive(Default)]
struct State {
    /// Whether the client can show a form, which lets it review actions.
    elicitation: bool,
    /// Running tool calls by request ID.
    calls: HashMap<String, CancellationToken>,
    /// Requests sent to the client by their ID.
    pending: HashMap<String, oneshot::Sender<Option<Value>>>,
}

impl Server {
    fn send(&self, message: Value) {
        let _ = self.out.send(message);
    }

    fn receive(self: &Arc<Self>, message: Value, calls: &mut JoinSet<()>) {
        if message.is_array() {
            self.send(error(
                Value::Null,
                INVALID_REQUEST,
                "batches are not supported",
            ));
            return;
        }
        let method = message.get("method").and_then(Value::as_str);
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, message.get("id").cloned()) {
            (Some(method), Some(id)) => self.request(method, id, params, calls),
            (Some(method), None) => self.notification(method, &params),
            (None, Some(id)) => self.response(&id, &message),
            (None, None) => self.send(error(Value::Null, INVALID_REQUEST, "not JSON-RPC")),
        }
    }

    fn request(self: &Arc<Self>, method: &str, id: Value, params: Value, calls: &mut JoinSet<()>) {
        let reply = match method {
            "initialize" => Ok(self.initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": [tool()]})),
            "tools/call" if params["name"] != TOOL => {
                Err((INVALID_PARAMS, format!("unknown tool {}", params["name"])))
            }
            "tools/call" => match self.state.lock().unwrap().calls.entry(key(&id)) {
                Entry::Occupied(_) => {
                    Err((INVALID_REQUEST, format!("request {id} is still running")))
                }
                Entry::Vacant(slot) => {
                    let cancel = slot.insert(CancellationToken::new()).clone();
                    let server = self.clone();
                    calls.spawn(async move { server.call(id, params, cancel).await });
                    return;
                }
            },
            // A server of the 2025 versions answers this with an error, so the client falls
            // back to `initialize`.
            _ => Err((
                METHOD_NOT_FOUND,
                format!("method {method} is not supported"),
            )),
        };
        self.send(match reply {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err((code, message)) => error(id, code, &message),
        });
    }

    fn initialize(&self, params: &Value) -> Value {
        let requested = params["protocolVersion"].as_str().unwrap_or_default();
        let version = VERSIONS
            .into_iter()
            .find(|version| *version == requested)
            .unwrap_or(VERSIONS[0]);
        // An empty `elicitation` object means forms, and so does one that names `form`.
        let elicitation = params["capabilities"]["elicitation"]
            .as_object()
            .is_some_and(|modes| modes.is_empty() || modes.contains_key("form"));
        self.state.lock().unwrap().elicitation = elicitation;
        json!({
            "protocolVersion": version,
            "capabilities": {"tools": {"listChanged": false}},
            "serverInfo": {"name": "alsvith", "title": "Alsvith", "version": VERSION},
            "instructions": "Call the alsvith tool with a task. Alsvith works in its own workspace with its own tools and approval policy, and returns its answer with a session_id that continues the conversation.",
        })
    }

    fn notification(&self, method: &str, params: &Value) {
        if method == "notifications/cancelled"
            && let Some(cancel) = self
                .state
                .lock()
                .unwrap()
                .calls
                .get(&key(&params["requestId"]))
        {
            cancel.cancel();
        }
    }

    fn response(&self, id: &Value, message: &Value) {
        let waiting = self.state.lock().unwrap().pending.remove(&key(id));
        if let Some(waiting) = waiting {
            let _ = waiting.send(message.get("result").cloned());
        }
    }

    fn cancel_all(&self) {
        let mut state = self.state.lock().unwrap();
        for cancel in state.calls.values() {
            cancel.cancel();
        }
        // A review that waits for the gone client counts as unreviewed.
        state.pending.clear();
    }

    /// Sends a request to the client and waits for its result, or `None` for an error.
    async fn ask(&self, method: &str, params: Value) -> Option<Value> {
        let id = json!(format!(
            "alsvith-{}",
            self.next_id.fetch_add(1, Ordering::Relaxed)
        ));
        let (sender, receiver) = oneshot::channel();
        self.state.lock().unwrap().pending.insert(key(&id), sender);
        let mut outstanding = Outstanding {
            server: self,
            id: id.clone(),
            answered: false,
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let answer = tokio::time::timeout(Duration::from_secs(REVIEW_SECONDS), receiver).await;
        outstanding.answered = matches!(answer, Ok(Ok(_)));
        answer.ok()?.ok()?
    }

    async fn call(self: Arc<Self>, id: Value, params: Value, cancel: CancellationToken) {
        let progress = params["_meta"]["progressToken"].clone();
        let result = match self
            .clone()
            .run(&params["arguments"], progress, cancel.clone())
            .await
        {
            Ok(result) => result,
            Err(error) => tool_error(&format!("{error:#}")),
        };
        self.state.lock().unwrap().calls.remove(&key(&id));
        // A cancelled request gets no answer.
        if !cancel.is_cancelled() {
            self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
        }
    }

    async fn run(
        self: Arc<Self>,
        arguments: &Value,
        progress: Value,
        cancel: CancellationToken,
    ) -> Result<Value> {
        let prompt = arguments["prompt"]
            .as_str()
            .filter(|prompt| !prompt.trim().is_empty())
            .context("give the task as a non-empty prompt")?
            .to_owned();
        let resume = match &arguments["session_id"] {
            Value::Null => None,
            Value::String(id) => Some(
                Uuid::parse_str(id)
                    .context("session_id must be a session ID from an earlier answer")?,
            ),
            _ => anyhow::bail!("session_id must be a session ID from an earlier answer"),
        };
        if let Some(extra) = arguments.as_object().and_then(|fields| {
            fields
                .keys()
                .find(|name| !matches!(name.as_str(), "prompt" | "session_id"))
        }) {
            anyhow::bail!("the alsvith tool does not take {extra:?}");
        }
        let engine = load_for_delivery(
            self.config.clone(),
            self.data.clone(),
            &self.options,
            false,
            resume,
        )
        .await?;
        for notice in &engine.connection_notices {
            eprintln!("{}", safe_text(&notice.to_string()));
        }
        let request = Uuid::new_v4();
        let session = resume.unwrap_or(request);
        let answer = Arc::new(Mutex::new(Answer::default()));
        let emit = {
            let answer = answer.clone();
            let server = self.clone();
            let count = AtomicU64::new(0);
            Arc::new(move |event: Event| {
                answer.lock().unwrap().record(&event.body);
                if !progress.is_null()
                    && let Some(message) = progress_message(&event.body)
                {
                    let progress_count = count.fetch_add(1, Ordering::Relaxed) + 1;
                    server.send(json!({
                        "jsonrpc": "2.0",
                        "method": "notifications/progress",
                        "params": {"progressToken": progress, "progress": progress_count, "message": message},
                    }));
                }
            })
        };
        let forms = self.state.lock().unwrap().elicitation;
        let reviewer = Arc::new(ClientReview {
            enabled: forms,
            server: self.clone(),
        });
        let submission = engine
            .submit(
                session,
                resume.is_some(),
                request,
                Invocation {
                    prompt,
                    ..Invocation::default()
                },
                RunSignals {
                    reviewer,
                    emit,
                    cancel,
                },
            )
            .await?;
        let receipt = submission.receipt;
        let answer = std::mem::take(&mut answer.lock().unwrap().text);
        let completed = receipt.status == RequestStatus::Completed;
        let mut text = answer.clone();
        if !completed || text.is_empty() {
            let note = match &receipt.detail {
                Some(detail) => format!("The turn ended as {}: {detail}", receipt.status_label()),
                None => format!("The turn ended as {}.", receipt.status_label()),
            };
            text = if text.is_empty() {
                note
            } else {
                format!("{text}\n\n{note}")
            };
            if receipt.status == RequestStatus::Blocked && !forms {
                text.push_str(
                    "\n\nThis client cannot show review forms. Use a client with MCP forms (elicitation), or start the server with a policy that allows the action.",
                );
            }
        }
        let mut structured = json!({
            "session_id": receipt.session_id,
            "request_id": receipt.request_id,
            "status": receipt.status.as_str(),
            "answer": answer,
        });
        if let Some(detail) = &receipt.detail {
            structured["detail"] = json!(detail);
        }
        Ok(json!({
            "content": [{"type": "text", "text": text}],
            "structuredContent": structured,
            "isError": !completed,
        }))
    }
}

/// A request to the client that is still open. When the turn stops waiting for it, such as
/// when the call is cancelled, the client hears that the request is withdrawn.
struct Outstanding<'a> {
    server: &'a Server,
    id: Value,
    answered: bool,
}

impl Drop for Outstanding<'_> {
    fn drop(&mut self) {
        self.server
            .state
            .lock()
            .unwrap()
            .pending
            .remove(&key(&self.id));
        if !self.answered {
            self.server.send(json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": self.id, "reason": "Alsvith no longer needs the answer"},
            }));
        }
    }
}

/// The text of the model's last step, which holds its answer.
#[derive(Default)]
struct Answer {
    step: u32,
    text: String,
}

impl Answer {
    fn record(&mut self, body: &EventBody) {
        if let EventBody::TextDelta { text, step } = body {
            if *step != self.step {
                self.step = *step;
                self.text.clear();
            }
            self.text.push_str(text);
        }
    }
}

fn progress_message(body: &EventBody) -> Option<String> {
    match body {
        EventBody::ModelStarted { step, .. } => Some(format!("Working, step {step}")),
        EventBody::ToolFinished { result, .. } => {
            let status = format!("{:?}", result.status).to_lowercase();
            Some(format!("{} {status}", safe_text(&result.name)))
        }
        _ => None,
    }
}

/// Asks the client's user to allow an action or answer the model's questions with a form,
/// when the client can show one.
struct ClientReview {
    enabled: bool,
    server: Arc<Server>,
}

#[async_trait]
impl Reviewer for ClientReview {
    async fn review(&self, review: Review) -> Decision {
        if !self.enabled {
            return Decision::Unavailable;
        }
        let message = review_text(&format!(
            "Alsvith asks to use {} on {}.\n\n{}",
            review.tool, review.plan.target, review.plan.preview
        ));
        let params = json!({
            "message": message,
            "requestedSchema": {
                "type": "object",
                "properties": {
                    "approve": {
                        "type": "boolean",
                        "title": "Allow this action",
                        "default": true,
                    },
                },
                "required": ["approve"],
            },
        });
        let Some(result) = self.server.ask("elicitation/create", params).await else {
            return Decision::Unavailable;
        };
        match (result["action"].as_str(), &result["content"]["approve"]) {
            (Some("accept"), Value::Bool(true)) => Decision::Approve,
            (Some("accept" | "decline" | "cancel"), _) => Decision::Decline,
            _ => Decision::Unavailable,
        }
    }

    fn accepts_questions(&self) -> bool {
        self.enabled
    }

    async fn ask_question(&self, question: &QuestionRequest) -> QuestionResponse {
        if !self.enabled {
            return QuestionResponse::Unavailable;
        }
        let Ok(schema) = serde_json::to_value(questions::schema(question)) else {
            return QuestionResponse::Unavailable;
        };
        let params = json!({"message": questions::MESSAGE, "requestedSchema": schema});
        self.server
            .ask("elicitation/create", params)
            .await
            .and_then(|result| serde_json::from_value::<ElicitationAction>(result).ok())
            .and_then(|action| questions::reply(&question.form, action))
            .map_or(QuestionResponse::Unavailable, QuestionResponse::Reply)
    }
}

fn tool() -> Value {
    json!({
        "name": TOOL,
        "title": "Alsvith",
        "description": "Give Alsvith, a coding agent, a task to carry out in its workspace with its own tools and approval policy. It returns its answer and a session_id. Pass that session_id to continue the same conversation.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "prompt": {"type": "string", "description": "The task or question for Alsvith."},
                "session_id": {"type": "string", "description": "A session_id from an earlier answer, to continue that conversation."},
            },
            "required": ["prompt"],
            "additionalProperties": false,
        },
        "outputSchema": {
            "type": "object",
            "properties": {
                "session_id": {"type": "string"},
                "request_id": {"type": "string"},
                "status": {"type": "string"},
                "answer": {"type": "string"},
                "detail": {"type": "string"},
            },
            "required": ["session_id", "request_id", "status", "answer"],
        },
        "annotations": {"readOnlyHint": false, "openWorldHint": true},
    })
}

fn tool_error(message: &str) -> Value {
    json!({"content": [{"type": "text", "text": message}], "isError": true})
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// A request ID as a map key, so that `1` and `"1"` stay apart.
fn key(id: &Value) -> String {
    id.to_string()
}

/// Checks the options before the server starts reading requests.
pub(crate) fn check(ask_key: bool, session: Option<Uuid>) -> Result<()> {
    ensure!(
        !ask_key,
        "the MCP server reads requests on standard input, so it cannot ask for a key"
    );
    ensure!(
        session.is_none(),
        "the MCP server starts a conversation for each call. Pass session_id in the call instead"
    );
    Ok(())
}
