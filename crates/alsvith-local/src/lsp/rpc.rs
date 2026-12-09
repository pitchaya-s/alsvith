//! JSON-RPC with one language server over its standard input and output.

use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    sync::{oneshot, watch},
};

/// The largest message Alsvith reads from a language server.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
/// The longest header line Alsvith reads.
const MAX_HEADER: u64 = 1024;
/// How much of the server's error output is kept to explain a failure.
const KEPT_ERRORS: usize = 4096;
/// The request was answered while the server was still reading the project.
const CONTENT_MODIFIED: i64 = -32801;
const SERVER_CANCELLED: i64 = -32802;

type Reply = std::result::Result<Value, (i64, String)>;

/// What the server tells Alsvith without being asked.
#[derive(Default)]
struct Received {
    /// The latest diagnostics for each document, with the version they describe.
    diagnostics: HashMap<String, (Option<i64>, Vec<Value>)>,
    /// Work the server reported as begun and not yet ended, such as indexing.
    progress: BTreeSet<String>,
    /// The server said it is not yet done reading the project.
    busy: bool,
    /// The server has reported work or its status at least once.
    reported: bool,
    /// The end of the server's error output.
    errors: VecDeque<u8>,
    stopped: bool,
}

struct Shared {
    pending: Mutex<HashMap<i64, oneshot::Sender<Reply>>>,
    received: Mutex<Received>,
    /// Counts each change to `received`, so a caller can wait for one.
    changed: watch::Sender<u64>,
    /// Answers for `workspace/configuration`, by section.
    settings: Value,
    /// The workspace folder, for `workspace/workspaceFolders`.
    folders: Value,
}

impl Shared {
    fn received(&self) -> MutexGuard<'_, Received> {
        self.received
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn pending(&self) -> MutexGuard<'_, HashMap<i64, oneshot::Sender<Reply>>> {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn touch(&self) {
        self.changed.send_modify(|count| *count += 1);
    }
}

/// A connection to a running language server.
pub(super) struct Connection {
    writer: tokio::sync::Mutex<Box<dyn AsyncWrite + Send + Unpin>>,
    shared: Arc<Shared>,
    next: AtomicI64,
}

impl Connection {
    /// Read the server's messages and error output in the background.
    pub(super) fn new(
        input: impl AsyncWrite + Send + Unpin + 'static,
        output: impl AsyncRead + Send + Unpin + 'static,
        errors: impl AsyncRead + Send + Unpin + 'static,
        settings: Value,
        folders: Value,
    ) -> Arc<Self> {
        let connection = Arc::new(Self {
            writer: tokio::sync::Mutex::new(Box::new(input)),
            shared: Arc::new(Shared {
                pending: Mutex::default(),
                received: Mutex::default(),
                changed: watch::channel(0).0,
                settings,
                folders,
            }),
            next: AtomicI64::new(1),
        });
        tokio::spawn(read_messages(
            Arc::downgrade(&connection),
            connection.shared.clone(),
            output,
        ));
        tokio::spawn(keep_errors(connection.shared.clone(), errors));
        connection
    }

    async fn send(&self, message: &Value) -> Result<()> {
        let body = serde_json::to_vec(message)?;
        let mut writer = self.writer.lock().await;
        writer
            .write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())
            .await?;
        writer.write_all(&body).await?;
        writer.flush().await?;
        Ok(())
    }

    pub(super) async fn notify(&self, method: &str, params: Value) -> Result<()> {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await
            .with_context(|| self.stopped_reason())
    }

    /// Ask the server and wait up to `limit` for its answer. A request the server set aside
    /// while it reads the project is asked again once.
    pub(super) async fn request(
        &self,
        method: &str,
        params: Value,
        limit: Duration,
    ) -> Result<Value> {
        let deadline = tokio::time::Instant::now() + limit;
        let mut retried = false;
        loop {
            match self.ask(method, params.clone(), deadline).await? {
                Ok(value) => return Ok(value),
                Err((CONTENT_MODIFIED | SERVER_CANCELLED, _)) if !retried => {
                    retried = true;
                    tokio::time::sleep_until(
                        (tokio::time::Instant::now() + Duration::from_millis(500)).min(deadline),
                    )
                    .await;
                }
                Err((_, message)) => {
                    bail!("the language server could not answer {method}: {message}")
                }
            }
        }
    }

    async fn ask(
        &self,
        method: &str,
        params: Value,
        deadline: tokio::time::Instant,
    ) -> Result<Reply> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (sender, receiver) = oneshot::channel();
        self.shared.pending().insert(id, sender);
        if let Err(error) = self
            .send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await
        {
            self.shared.pending().remove(&id);
            return Err(error).with_context(|| self.stopped_reason());
        }
        match tokio::time::timeout_at(deadline, receiver).await {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(_)) => bail!("{}", self.stopped_reason()),
            Err(_) => {
                self.shared.pending().remove(&id);
                let _ = self.notify("$/cancelRequest", json!({"id": id})).await;
                bail!("the language server did not answer {method} in time")
            }
        }
    }

    /// Why the server can no longer answer, with the end of its error output.
    pub(super) fn stopped_reason(&self) -> String {
        let received = self.shared.received();
        let errors: Vec<u8> = received.errors.iter().copied().collect();
        let errors = String::from_utf8_lossy(&errors);
        match errors.trim() {
            "" => "the language server stopped".into(),
            errors => format!("the language server stopped. It reported:\n{errors}"),
        }
    }

    pub(super) fn stopped(&self) -> bool {
        self.shared.received().stopped
    }

    /// Wait until no reported work, such as indexing, is under way, or until the deadline. A
    /// server that has reported nothing yet has until `grace` to begin.
    pub(super) async fn settle(&self, grace: tokio::time::Instant, deadline: tokio::time::Instant) {
        let mut changes = self.shared.changed.subscribe();
        loop {
            let wait = {
                let received = self.shared.received();
                if received.stopped {
                    return;
                }
                if received.reported {
                    if received.progress.is_empty() && !received.busy {
                        return;
                    }
                    deadline
                } else {
                    grace.min(deadline)
                }
            };
            if tokio::time::timeout_at(wait, changes.changed())
                .await
                .is_err()
            {
                return;
            }
        }
    }

    /// The latest diagnostics for `uri`, waiting up to the deadline for ones that describe
    /// `version`. Servers that do not say which version they describe are waited for until
    /// they publish after `seen`.
    pub(super) async fn diagnostics(
        &self,
        uri: &str,
        version: i64,
        seen: u64,
        deadline: tokio::time::Instant,
    ) -> Option<Vec<Value>> {
        let mut changes = self.shared.changed.subscribe();
        loop {
            {
                let received = self.shared.received();
                if let Some((published, diagnostics)) = received.diagnostics.get(uri) {
                    let current = match published {
                        Some(published) => *published >= version,
                        None => *changes.borrow() > seen,
                    };
                    if current {
                        return Some(diagnostics.clone());
                    }
                }
                if received.stopped {
                    return None;
                }
            }
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                let received = self.shared.received();
                return received
                    .diagnostics
                    .get(uri)
                    .map(|(_, diagnostics)| diagnostics.clone());
            }
        }
    }

    /// A count of what the server has told Alsvith so far.
    pub(super) fn seen(&self) -> u64 {
        *self.shared.changed.borrow()
    }

    /// Forget published diagnostics for a document that is opened again.
    pub(super) fn forget(&self, uri: &str) {
        self.shared.received().diagnostics.remove(uri);
    }
}

async fn read_messages(
    connection: std::sync::Weak<Connection>,
    shared: Arc<Shared>,
    output: impl AsyncRead + Unpin,
) {
    let mut reader = BufReader::new(output);
    loop {
        let message = match read_message(&mut reader).await {
            Ok(Some(message)) => message,
            Ok(None) | Err(_) => break,
        };
        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match (method, id) {
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { continue };
                let reply = match message.get("error") {
                    Some(error) => Err((
                        error
                            .get("code")
                            .and_then(Value::as_i64)
                            .unwrap_or_default(),
                        error
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("no reason given")
                            .to_owned(),
                    )),
                    None => Ok(message.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(sender) = shared.pending().remove(&id) {
                    let _ = sender.send(reply);
                }
            }
            (Some(method), Some(id)) => {
                let Some(connection) = connection.upgrade() else {
                    break;
                };
                let answer = answer(&shared, method, message.get("params"));
                let reply = match answer {
                    Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                    Err(message) => json!({
                        "jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": message},
                    }),
                };
                if connection.send(&reply).await.is_err() {
                    break;
                }
            }
            (Some(method), None) => {
                received(&shared, method, message.get("params"));
            }
            (None, None) => {}
        }
    }
    shared.received().stopped = true;
    // Dropping the senders tells every waiting request that the server stopped.
    shared.pending().clear();
    shared.touch();
}

/// Answer a request from the server.
fn answer(
    shared: &Shared,
    method: &str,
    params: Option<&Value>,
) -> std::result::Result<Value, String> {
    match method {
        "workspace/configuration" => {
            let items = params
                .and_then(|params| params.get("items"))
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            Ok(Value::Array(
                items
                    .iter()
                    .map(|item| {
                        let section = item.get("section").and_then(Value::as_str);
                        section_of(&shared.settings, section)
                    })
                    .collect(),
            ))
        }
        "workspace/workspaceFolders" => Ok(shared.folders.clone()),
        "window/workDoneProgress/create"
        | "client/registerCapability"
        | "client/unregisterCapability"
        | "window/showMessageRequest"
        | "workspace/diagnostic/refresh"
        | "workspace/semanticTokens/refresh"
        | "workspace/inlayHint/refresh"
        | "workspace/codeLens/refresh" => Ok(Value::Null),
        "workspace/applyEdit" => Ok(json!({
            "applied": false,
            "failureReason": "Alsvith only reads code through the language server",
        })),
        _ => Err(format!("Alsvith does not handle {method}")),
    }
}

/// The settings under a dotted section name, or null.
fn section_of(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section.filter(|section| !section.is_empty()) else {
        return settings.clone();
    };
    section
        .split('.')
        .try_fold(settings, |value, key| value.get(key))
        .cloned()
        .unwrap_or(Value::Null)
}

/// Note a notification from the server.
fn received(shared: &Shared, method: &str, params: Option<&Value>) {
    let Some(params) = params else { return };
    match method {
        "textDocument/publishDiagnostics" => {
            let Some(uri) = params.get("uri").and_then(Value::as_str) else {
                return;
            };
            let diagnostics = params
                .get("diagnostics")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let version = params.get("version").and_then(Value::as_i64);
            shared
                .received()
                .diagnostics
                .insert(uri.to_owned(), (version, diagnostics));
        }
        "$/progress" => {
            let token = match params.get("token") {
                Some(Value::String(token)) => token.clone(),
                Some(Value::Number(token)) => token.to_string(),
                _ => return,
            };
            let mut received = shared.received();
            match params.pointer("/value/kind").and_then(Value::as_str) {
                Some("begin") => {
                    received.progress.insert(token);
                }
                Some("end") => {
                    received.progress.remove(&token);
                }
                _ => return,
            }
            received.reported = true;
        }
        // Sent by servers, such as rust-analyzer, that say when they have read the project.
        "experimental/serverStatus" => {
            let mut received = shared.received();
            received.busy = params.get("quiescent").and_then(Value::as_bool) == Some(false);
            received.reported = true;
        }
        _ => return,
    }
    shared.touch();
}

async fn keep_errors(shared: Arc<Shared>, mut errors: impl AsyncRead + Unpin) {
    let mut buffer = [0; 4096];
    while let Ok(size) = errors.read(&mut buffer).await {
        if size == 0 {
            return;
        }
        let mut received = shared.received();
        received.errors.extend(&buffer[..size]);
        let excess = received.errors.len().saturating_sub(KEPT_ERRORS);
        received.errors.drain(..excess);
    }
}

/// Read one message, or `None` at the end of the output.
async fn read_message(reader: &mut (impl AsyncBufReadExt + Unpin)) -> Result<Option<Value>> {
    let mut length = None;
    loop {
        let mut line = String::new();
        let read = (&mut *reader).take(MAX_HEADER).read_line(&mut line).await?;
        if read == 0 {
            return Ok(None);
        }
        ensure!(
            line.ends_with('\n'),
            "a header from the language server is too long"
        );
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            length = Some(value.trim().parse::<usize>()?);
        }
    }
    let length = length.context("a message from the language server has no length")?;
    ensure!(
        length <= MAX_MESSAGE,
        "a message from the language server is larger than 64 MiB"
    );
    let mut body = vec![0; length];
    reader.read_exact(&mut body).await?;
    Ok(Some(serde_json::from_slice(&body)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn messages_are_framed_by_their_length() {
        let body = r#"{"result":[1,2]}"#;
        let text = format!(
            "Content-Length: {}\r\nContent-Type: application/json\r\n\r\n{body}content-length: 2\r\n\r\n{{}}",
            body.len()
        );
        let mut reader = BufReader::new(text.as_bytes());
        assert_eq!(
            read_message(&mut reader).await.unwrap(),
            Some(json!({"result": [1, 2]}))
        );
        assert_eq!(read_message(&mut reader).await.unwrap(), Some(json!({})));
        assert_eq!(read_message(&mut reader).await.unwrap(), None);

        let unframed = "Content-Type: application/json\r\n\r\n{}";
        let error = read_message(&mut BufReader::new(unframed.as_bytes()))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no length"), "{error}");
        let endless = "X".repeat(2000);
        assert!(
            read_message(&mut BufReader::new(endless.as_bytes()))
                .await
                .is_err()
        );
    }

    #[test]
    fn configuration_is_answered_by_section() {
        let settings = json!({"rust-analyzer": {"check": {"command": "clippy"}}});
        assert_eq!(
            section_of(&settings, Some("rust-analyzer.check")),
            json!({"command": "clippy"})
        );
        assert_eq!(section_of(&settings, Some("python")), Value::Null);
        assert_eq!(section_of(&settings, None), settings);
    }
}
