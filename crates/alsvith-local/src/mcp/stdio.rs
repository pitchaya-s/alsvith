mod launch;

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{ChildStdin, ChildStdout},
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

use super::{
    config::ServerConfig,
    notifications::ToolListChanges,
    rpc::{self, Incoming, Outcome},
};

pub(super) use launch::validate_stdio;

const MAX_LINE_BYTES: usize = 256 * 1024;
const MAX_PENDING: usize = 32;

#[derive(Clone)]
pub(super) struct Stdio(Arc<Client>);

struct Client {
    output: mpsc::Sender<Frame>,
    stop: CancellationToken,
    failure: Arc<OnceLock<String>>,
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct Frame {
    line: Vec<u8>,
    delivery: Delivery,
}

enum Delivery {
    Request(String, oneshot::Sender<Outcome>),
    Notification(oneshot::Sender<()>),
    Response,
}

type Pending = Mutex<BTreeMap<String, oneshot::Sender<Outcome>>>;

impl Stdio {
    pub(super) async fn start(
        config: &ServerConfig,
        args: &[String],
        base: &Path,
        changes: Arc<ToolListChanges>,
    ) -> Result<Self> {
        let mut command = launch::command(config, args, base).await?;
        let mut process = launch::Process::start(&mut command)?;
        let stdin = process
            .child
            .stdin
            .take()
            .context("missing MCP command stdin")?;
        let stdout = process
            .child
            .stdout
            .take()
            .context("missing MCP command stdout")?;
        let (output, mut queue) = mpsc::channel(MAX_PENDING);
        let responses = output.downgrade();
        let client = Arc::new(Client {
            output,
            stop: CancellationToken::new(),
            failure: Arc::new(OnceLock::new()),
        });
        let stop = client.stop.clone();
        let failure = client.failure.clone();
        let timeout = Duration::from_secs(config.tool_timeout_sec);
        tokio::spawn(async move {
            let pending = Pending::default();
            let result = tokio::select! {
                biased;
                _ = stop.cancelled() => Ok(()),
                result = read(stdout, &pending, responses, &changes) => result,
                result = write(stdin, &mut queue, &pending, timeout) => result,
            };
            if let Err(error) = result {
                let _ = failure.set(error.to_string());
            }
            drop(queue);
            drop(pending);
            process.stop().await;
        });
        Ok(Self(client))
    }

    pub(super) async fn send(&self, id: &str, request: &Value) -> Result<Outcome> {
        let (tx, rx) = oneshot::channel();
        self.enqueue(request, Delivery::Request(id.to_owned(), tx))
            .await?;
        rx.await.map_err(|_| self.closed())
    }

    pub(super) async fn notify(&self, notification: &Value) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.enqueue(notification, Delivery::Notification(tx))
            .await?;
        rx.await.map_err(|_| self.closed())
    }

    pub(super) fn is_open(&self) -> bool {
        !self.0.output.is_closed()
    }

    async fn enqueue(&self, message: &Value, delivery: Delivery) -> Result<()> {
        self.0
            .output
            .send(Frame::encode(message, delivery)?)
            .await
            .map_err(|_| self.closed())
    }

    fn closed(&self) -> anyhow::Error {
        anyhow::anyhow!(
            self.0
                .failure
                .get()
                .map_or("MCP stdio connection closed", String::as_str)
                .to_owned()
        )
    }
}

impl Frame {
    fn encode(message: &Value, delivery: Delivery) -> Result<Self> {
        let mut line = serde_json::to_vec(message)?;
        ensure!(
            line.len() < MAX_LINE_BYTES,
            "MCP stdio message exceeds byte limit"
        );
        line.push(b'\n');
        Ok(Self { line, delivery })
    }
}

async fn write(
    mut stdin: ChildStdin,
    queue: &mut mpsc::Receiver<Frame>,
    pending: &Pending,
    timeout: Duration,
) -> Result<()> {
    while let Some(frame) = queue.recv().await {
        let completion = match frame.delivery {
            Delivery::Request(id, reply) => {
                if reply.is_closed() {
                    continue;
                }
                let mut requests = pending.lock().expect("MCP pending requests lock");
                requests.retain(|_, request| !request.is_closed());
                ensure!(
                    requests.len() < MAX_PENDING,
                    "too many in-flight MCP stdio requests"
                );
                requests.insert(id, reply);
                None
            }
            Delivery::Notification(completion) => Some(completion),
            Delivery::Response => None,
        };
        tokio::time::timeout(timeout, stdin.write_all(&frame.line))
            .await
            .context("MCP command stdin write timed out")?
            .context("MCP command stdin write failed")?;
        if let Some(completion) = completion {
            let _ = completion.send(());
        }
    }
    Ok(())
}

async fn read(
    stdout: ChildStdout,
    pending: &Pending,
    responses: mpsc::WeakSender<Frame>,
    changes: &ToolListChanges,
) -> Result<()> {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    loop {
        let bytes = stdout
            .fill_buf()
            .await
            .context("MCP command stdout read failed")?;
        ensure!(!bytes.is_empty(), "MCP command closed stdout");
        let newline = bytes.iter().position(|byte| *byte == b'\n');
        let length = newline.map_or(bytes.len(), |index| index + 1);
        ensure!(
            line.len() + length <= MAX_LINE_BYTES,
            "MCP stdio message exceeds byte limit"
        );
        line.extend_from_slice(&bytes[..length]);
        stdout.consume(length);
        if newline.is_none() {
            continue;
        }
        match rpc::decode(&line)? {
            Incoming::Response { id, outcome } => {
                if let Some(reply) = id.as_str().and_then(|id| {
                    pending
                        .lock()
                        .expect("MCP pending requests lock")
                        .remove(id)
                }) {
                    let _ = reply.send(outcome);
                }
            }
            Incoming::Request {
                id: Some(id),
                method,
                ..
            } if id.is_string() || id.is_i64() || id.is_u64() => {
                let response = if method == "ping" {
                    json!({"jsonrpc":"2.0", "id":id, "result":{}})
                } else {
                    json!({"jsonrpc":"2.0", "id":id, "error":{"code":-32601,"message":"Method not found"}})
                };
                let Some(output) = responses.upgrade() else {
                    return Ok(());
                };
                output
                    .try_send(Frame::encode(&response, Delivery::Response)?)
                    .map_err(|_| anyhow::anyhow!("MCP stdio output queue is unavailable"))?;
            }
            Incoming::Request { id: Some(_), .. } => bail!("invalid MCP server request ID"),
            Incoming::Request {
                id: None, method, ..
            } => changes.observe(&method),
        }
        line.clear();
    }
}
