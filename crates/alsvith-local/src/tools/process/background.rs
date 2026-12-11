//! Commands the model leaves running with `process_start`, and the tools that follow and stop
//! them.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use alsvith_core::{Action, ActionContext, ActionResult, Effect, Plan};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::AsyncReadExt, process::Child, sync::watch};
use tokio_util::sync::CancellationToken;

use crate::config::BackgroundSettings;

pub(crate) const START_TOOL: &str = "process_start";
pub(crate) const OUTPUT_TOOL: &str = "process_output";
pub(crate) const STOP_TOOL: &str = "process_stop";

/// Ended processes that stay listed, so their last output can still be read.
const KEPT_ENDED: usize = 16;
/// The longest `process_output` waits for new output.
const MAX_WAIT_SECONDS: u64 = 30;
/// How long a stopped command has to end before Alsvith gives up waiting.
const STOP_GRACE: Duration = Duration::from_secs(5);
/// How long the output of a command that ended may take to arrive before its end is recorded.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// A command that has started, with what it needs while it runs.
pub(super) struct Spawned {
    pub child: Child,
    /// The projected files, kept until the command has ended.
    pub snapshot: Option<tempfile::TempDir>,
    pub timeout: Duration,
}

/// The processes of one conversation. Every process stops when the last copy is dropped.
#[derive(Clone, Default)]
pub(crate) struct Processes {
    registry: Arc<Registry>,
}

#[derive(Default)]
struct Registry {
    processes: Mutex<BTreeMap<u32, Arc<Process>>>,
    next: AtomicU32,
    stop: CancellationToken,
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

struct Process {
    command: String,
    started: Instant,
    state: Mutex<State>,
    /// Counts output and the end, so a reader can wait for either.
    changed: watch::Sender<u64>,
    stop: CancellationToken,
}

#[derive(Default)]
struct State {
    /// The most recent output.
    kept: VecDeque<u8>,
    /// Output dropped from the front of `kept` to respect the limit.
    dropped: u64,
    /// Where the model's last read ended, counted from the first byte.
    read: u64,
    ended: Option<(String, Duration)>,
}

impl State {
    fn written(&self) -> u64 {
        self.dropped + self.kept.len() as u64
    }
}

/// What the terminal shows about a process.
#[derive(Clone, Debug)]
pub struct ProcessSummary {
    pub number: u32,
    pub command: String,
    /// How long it has run, or ran.
    pub elapsed: Duration,
    /// How it ended, while it is listed after the end.
    pub ended: Option<String>,
    /// The last of its output.
    pub output: String,
}

impl Process {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn push(&self, bytes: &[u8], limit: usize) {
        {
            let mut state = self.state();
            state.kept.extend(bytes);
            let excess = state.kept.len().saturating_sub(limit);
            state.kept.drain(..excess);
            state.dropped += excess as u64;
        }
        self.changed.send_modify(|count| *count += 1);
    }

    fn end(&self, how: String) {
        self.state().ended = Some((how, self.started.elapsed()));
        self.changed.send_modify(|count| *count += 1);
    }

    fn running(&self) -> bool {
        self.state().ended.is_none()
    }

    /// Wait up to `wait` for output the model has not read, or for the end.
    async fn settle(&self, wait: Duration) {
        let mut changes = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            {
                let state = self.state();
                if state.ended.is_some() || state.written() > state.read {
                    return;
                }
            }
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                return;
            }
        }
    }

    /// Describe the process and the output the model has not read, and mark it read.
    fn report(&self, number: u32) -> String {
        let mut state = self.state();
        let mut text = match &state.ended {
            Some((how, after)) => format!(
                "Process {number} {how} after {}: `{}`.",
                duration(*after),
                self.command
            ),
            None => format!(
                "Process {number} is running, started {} ago: `{}`.",
                duration(self.started.elapsed()),
                self.command
            ),
        };
        let written = state.written();
        if written == state.read {
            text.push_str("\nNo new output.");
            return text;
        }
        text.push_str("\nNew output:\n");
        if state.read < state.dropped {
            text.push_str(&format!(
                "[{} earlier bytes were dropped]\n",
                state.dropped - state.read
            ));
        }
        let skip = usize::try_from(state.read.saturating_sub(state.dropped)).unwrap_or(usize::MAX);
        let unread: Vec<u8> = state.kept.iter().skip(skip).copied().collect();
        text.push_str(String::from_utf8_lossy(&unread).trim_end());
        state.read = written;
        text
    }

    fn summary(&self, number: u32) -> ProcessSummary {
        let state = self.state();
        let (ended, elapsed) = match &state.ended {
            Some((how, after)) => (Some(how.clone()), *after),
            None => (None, self.started.elapsed()),
        };
        let kept: Vec<u8> = state.kept.iter().copied().collect();
        ProcessSummary {
            number,
            command: self.command.clone(),
            elapsed,
            ended,
            output: String::from_utf8_lossy(&kept).into_owned(),
        }
    }
}

/// `90 seconds`, `4 minutes` or `2 hours`, for reports.
fn duration(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        1 => "1 second".into(),
        0..=119 => format!("{seconds} seconds"),
        120..=7199 => format!("{} minutes", seconds / 60),
        _ => format!("{} hours", seconds / 3600),
    }
}

impl Processes {
    fn list(&self) -> MutexGuard<'_, BTreeMap<u32, Arc<Process>>> {
        self.registry
            .processes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn get(&self, number: u32) -> Result<Arc<Process>> {
        self.list().get(&number).cloned().with_context(|| {
            format!(
                "there is no process {number}. Call process_output without a number to list them"
            )
        })
    }

    /// Refuse a new process while `limit` are running.
    pub(super) fn ensure_room(&self, limit: u8) -> Result<()> {
        let running = self.running();
        ensure!(
            running < usize::from(limit),
            "the session's limit of {limit} running background processes is reached. Stop one with process_stop first"
        );
        Ok(())
    }

    /// Follow a command that has started, and return its number.
    fn start(
        &self,
        spawned: Spawned,
        command: String,
        settings: &BackgroundSettings,
    ) -> Result<u32> {
        let mut spawned = spawned;
        let (Some(stdout), Some(stderr)) =
            (spawned.child.stdout.take(), spawned.child.stderr.take())
        else {
            bail!("the command's output could not be read");
        };
        let number = self.registry.next.fetch_add(1, Ordering::Relaxed) + 1;
        let process = Arc::new(Process {
            command,
            started: Instant::now(),
            state: Mutex::default(),
            changed: watch::channel(0).0,
            stop: self.registry.stop.child_token(),
        });
        {
            let mut list = self.list();
            let ended: Vec<u32> = list
                .iter()
                .filter(|(_, process)| !process.running())
                .map(|(number, _)| *number)
                .collect();
            for old in ended
                .iter()
                .take(ended.len().saturating_sub(KEPT_ENDED - 1))
            {
                list.remove(old);
            }
            list.insert(number, process.clone());
        }
        let limit = settings.output_bytes;
        let readers = [
            tokio::spawn(copy(stdout, process.clone(), limit)),
            tokio::spawn(copy(stderr, process.clone(), limit)),
        ];
        tokio::spawn(follow(process, spawned, readers));
        Ok(number)
    }

    /// What every listed process is doing, for the terminal.
    pub(crate) fn summaries(&self) -> Vec<ProcessSummary> {
        self.list()
            .iter()
            .map(|(number, process)| process.summary(*number))
            .collect()
    }

    /// How many processes are running.
    pub(crate) fn running(&self) -> usize {
        self.list()
            .values()
            .filter(|process| process.running())
            .count()
    }

    /// Stop a process, wait for it to end, and report its last output.
    pub(crate) async fn stop(&self, number: u32) -> Result<String> {
        let process = self.get(number)?;
        if process.running() {
            process.stop.cancel();
            process.settle_end(STOP_GRACE).await;
        }
        Ok(process.report(number))
    }

    async fn read(&self, number: u32, wait: Duration) -> Result<String> {
        let process = self.get(number)?;
        process.settle(wait).await;
        Ok(process.report(number))
    }

    fn overview(&self) -> String {
        let list = self.list();
        if list.is_empty() {
            return "No processes were started in this session.".into();
        }
        list.iter()
            .map(|(number, process)| {
                let state = process.state();
                let unread = state.written() - state.read;
                let how = match &state.ended {
                    Some((how, _)) => how.clone(),
                    None => format!("running for {}", duration(process.started.elapsed())),
                };
                format!(
                    "Process {number}: `{}`, {how}, {unread} unread bytes",
                    process.command
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl Process {
    async fn settle_end(&self, wait: Duration) {
        let mut changes = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + wait;
        while self.running() {
            if tokio::time::timeout_at(deadline, changes.changed())
                .await
                .is_err()
            {
                return;
            }
        }
    }
}

async fn copy(mut stream: impl tokio::io::AsyncRead + Unpin, process: Arc<Process>, limit: usize) {
    let mut buffer = [0; 4096];
    while let Ok(size) = stream.read(&mut buffer).await {
        if size == 0 {
            return;
        }
        process.push(&buffer[..size], limit);
    }
}

/// Wait for the command to end, stop it when asked or at its time limit, and record how it
/// ended.
async fn follow(
    process: Arc<Process>,
    spawned: Spawned,
    readers: [tokio::task::JoinHandle<()>; 2],
) {
    let Spawned {
        mut child,
        snapshot,
        timeout,
    } = spawned;
    let ended = tokio::select! {
        _ = process.stop.cancelled() => Err("was stopped".to_owned()),
        status = tokio::time::timeout(timeout, child.wait()) => match status {
            Ok(Ok(status)) => Ok(status),
            Ok(Err(error)) => Err(format!("could not be observed: {error}")),
            Err(_) => Err(format!("was stopped at its {} second limit", timeout.as_secs())),
        },
    };
    let how = match ended {
        Ok(status) => format!("ended with {status}"),
        Err(how) => {
            let _ = child.start_kill();
            match tokio::time::timeout(STOP_GRACE, child.wait()).await {
                Ok(Ok(_)) => how,
                _ => format!("{how}, but its end could not be confirmed"),
            }
        }
    };
    // Ending the sandbox ends every process in it, so both pipes close. A reader that is still
    // busy after a moment keeps adding what remains after the end is recorded.
    let _ = tokio::time::timeout(DRAIN_GRACE, async {
        for reader in readers {
            let _ = reader.await;
        }
    })
    .await;
    drop(snapshot);
    process.end(how);
}

/// Start a prepared command when its call is approved.
pub(super) struct StartAction {
    pub plan: Plan,
    pub subject: Option<alsvith_core::ApprovalSubject>,
    pub command: String,
    pub processes: Processes,
    pub settings: BackgroundSettings,
    #[cfg(target_os = "linux")]
    pub sandbox: super::linux::Sandbox,
}

#[async_trait]
impl Action for StartAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn approval_subject(&self) -> Option<alsvith_core::ApprovalSubject> {
        self.subject
            .as_ref()
            .map(|subject| alsvith_core::ApprovalSubject {
                fingerprint: subject.fingerprint.clone(),
                summary: subject.summary.clone(),
            })
    }

    fn recovery_hint(&self) -> Option<String> {
        self.subject.as_ref().map(|_| {
            "This command started in the background in the workspace and stopped when the session was interrupted. It may have changed files. Inspect the workspace before starting it again.".into()
        })
    }

    async fn execute(self: Box<Self>, _: ActionContext) -> ActionResult {
        if let Err(error) = self.processes.ensure_room(self.settings.max_processes) {
            return ActionResult::Rejected(format!("{error:#}"));
        }
        #[cfg(target_os = "linux")]
        let spawned = self.sandbox.spawn();
        #[cfg(not(target_os = "linux"))]
        let spawned: std::result::Result<Spawned, String> =
            Err("contained process execution is unavailable on this platform".into());
        let spawned = match spawned {
            Ok(spawned) => spawned,
            Err(reason) => return ActionResult::Rejected(reason),
        };
        let number = match self.processes.start(spawned, self.command, &self.settings) {
            Ok(number) => number,
            Err(error) => return ActionResult::Uncertain(format!("{error:#}")),
        };
        let wait = Duration::from_secs(self.settings.start_seconds.into());
        match self.processes.read(number, wait).await {
            Ok(report) => ActionResult::Completed {
                content: format!(
                    "Started process {number}. Read its output with process_output and stop it with process_stop.\n{report}"
                ),
                source: "background process".into(),
                images: Vec::new(),
            },
            Err(error) => ActionResult::Uncertain(format!("{error:#}")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputRequest {
    #[serde(default)]
    number: Option<u32>,
    #[serde(default)]
    wait_seconds: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StopRequest {
    number: u32,
}

enum Follow {
    Output(OutputRequest),
    Stop(StopRequest),
}

/// Read or stop processes the session started. Neither changes the workspace.
struct FollowAction {
    plan: Plan,
    follow: Follow,
    processes: Processes,
}

pub(in crate::tools) fn prepare(
    name: &str,
    arguments: Value,
    processes: Processes,
) -> Result<Box<dyn Action>> {
    let invalid = |_| anyhow::anyhow!("arguments did not match the registered schema");
    let (follow, preview) = if name == OUTPUT_TOOL {
        let request: OutputRequest = serde_json::from_value(arguments).map_err(invalid)?;
        ensure!(
            request.wait_seconds <= MAX_WAIT_SECONDS,
            "wait_seconds must be from 0 to {MAX_WAIT_SECONDS}"
        );
        let preview = match request.number {
            Some(number) => format!("Read the output of process {number}"),
            None => "List the processes".into(),
        };
        (Follow::Output(request), preview)
    } else {
        let request: StopRequest = serde_json::from_value(arguments).map_err(invalid)?;
        let preview = format!("Stop process {}", request.number);
        (Follow::Stop(request), preview)
    };
    Ok(Box::new(FollowAction {
        plan: Plan {
            effect: Effect::LocalCompute,
            target: "background processes".into(),
            preview,
        },
        follow,
        processes,
    }))
}

#[async_trait]
impl Action for FollowAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let result = match self.follow {
            Follow::Output(OutputRequest { number: None, .. }) => Ok(self.processes.overview()),
            Follow::Output(OutputRequest {
                number: Some(number),
                wait_seconds,
            }) => tokio::select! {
                _ = cancel.cancelled() => Err(anyhow::anyhow!("reading was cancelled")),
                report = self.processes.read(number, Duration::from_secs(wait_seconds)) => report,
            },
            Follow::Stop(StopRequest { number }) => self.processes.stop(number).await,
        };
        match result {
            Ok(content) => ActionResult::Completed {
                content,
                source: "background process".into(),
                images: Vec::new(),
            },
            Err(error) => ActionResult::Rejected(format!("{error:#}")),
        }
    }
}

/// The schemas of the tools that follow and stop processes.
pub(in crate::tools) fn specification(name: &str) -> alsvith_core::ToolSpec {
    let (description, schema) = if name == OUTPUT_TOOL {
        (
            "Read what a process started with process_start printed since you last read it, and whether it still runs. Without number, list the processes.",
            json!({
                "type":"object",
                "properties":{
                    "number":{"type":"integer","minimum":1},
                    "wait_seconds":{"type":"integer","minimum":0,"maximum":MAX_WAIT_SECONDS,"description":"wait this long for new output when there is none yet"},
                },
                "additionalProperties":false,
            }),
        )
    } else {
        (
            "Stop a process started with process_start and read its last output.",
            json!({
                "type":"object",
                "properties":{"number":{"type":"integer","minimum":1}},
                "required":["number"],
                "additionalProperties":false,
            }),
        )
    };
    alsvith_core::ToolSpec {
        name: name.into(),
        description: description.into(),
        needs_operator: false,
        schema,
    }
}

#[cfg(test)]
mod tests {
    use std::process::Stdio;

    use tokio::process::Command;

    use super::*;

    fn spawn(script: &str) -> Spawned {
        Spawned {
            child: Command::new("sh")
                .args(["-c", script])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap(),
            snapshot: None,
            timeout: Duration::from_secs(20),
        }
    }

    #[tokio::test]
    async fn output_is_read_once_and_a_stopped_process_reports_its_end() {
        let processes = Processes::default();
        let settings = BackgroundSettings {
            output_bytes: 4096,
            ..BackgroundSettings::default()
        };
        let number = processes
            .start(
                spawn("echo ready; exec sleep 30"),
                "server".into(),
                &settings,
            )
            .unwrap();
        assert_eq!(number, 1);
        let first = processes.read(1, Duration::from_secs(5)).await.unwrap();
        assert!(
            first.starts_with("Process 1 is running, started"),
            "{first}"
        );
        assert!(first.ends_with("New output:\nready"), "{first}");
        let again = processes.read(1, Duration::ZERO).await.unwrap();
        assert!(again.ends_with("No new output."), "{again}");
        assert_eq!(processes.running(), 1);
        assert!(processes.ensure_room(1).is_err());

        let stopped = processes.stop(1).await.unwrap();
        assert!(
            stopped.starts_with("Process 1 was stopped after"),
            "{stopped}"
        );
        assert_eq!(processes.running(), 0);
        processes.ensure_room(1).unwrap();
        assert!(
            processes
                .overview()
                .contains("Process 1: `server`, was stopped")
        );
        let missing = processes.read(7, Duration::ZERO).await.unwrap_err();
        assert!(
            missing.to_string().contains("there is no process 7"),
            "{missing}"
        );
    }

    #[tokio::test]
    async fn long_output_keeps_its_end_and_says_what_was_dropped() {
        let processes = Processes::default();
        let settings = BackgroundSettings {
            output_bytes: 4096,
            ..BackgroundSettings::default()
        };
        processes
            .start(
                spawn("i=0; while [ $i -lt 2000 ]; do echo line $i; i=$((i+1)); done"),
                "printer".into(),
                &settings,
            )
            .unwrap();
        let process = processes.get(1).unwrap();
        process.settle_end(Duration::from_secs(10)).await;
        let report = processes.read(1, Duration::ZERO).await.unwrap();
        assert!(
            report.starts_with("Process 1 ended with exit status: 0 after"),
            "{report}"
        );
        assert!(report.contains("earlier bytes were dropped]"), "{report}");
        assert!(report.ends_with("line 1999"), "{report}");
        assert_eq!(
            processes.summaries()[0].ended.as_deref(),
            Some("ended with exit status: 0")
        );
    }

    #[tokio::test]
    async fn dropping_the_last_copy_stops_every_process() {
        let processes = Processes::default();
        processes
            .start(
                spawn("sleep 30"),
                "sleeper".into(),
                &BackgroundSettings::default(),
            )
            .unwrap();
        let process = processes.get(1).unwrap();
        drop(processes);
        process.settle_end(Duration::from_secs(10)).await;
        assert!(!process.running());
        assert_eq!(process.state().ended.as_ref().unwrap().0, "was stopped");
    }
}
