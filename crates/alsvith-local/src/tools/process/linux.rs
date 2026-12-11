//! The Bubblewrap sandbox that contains a command on Linux.

use std::{
    fs::{self, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Component, Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use alsvith_core::{ActionResult, ApprovalSubject, Effect, Plan};
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use tokio::{io::AsyncReadExt, process::Command};
use tokio_util::sync::CancellationToken;

use super::{Capture, ProcessScope};
use crate::{
    config::{ProcessMode, ProcessSettings, host_path},
    workspace::Workspace,
};

const BWRAP: &str = "/usr/bin/bwrap";
const TOOLCHAIN_MOUNTS: [(&str, &str); 4] = [
    ("--ro-bind", "/usr/bin"),
    ("--ro-bind", "/usr/lib"),
    ("--ro-bind-try", "/usr/lib64"),
    ("--ro-bind-try", "/usr/include"),
];
/// System locations a workspace must stay clear of when commands run inside it.
const SYSTEM_ROOTS: [&str; 6] = ["/usr", "/etc", "/proc", "/dev", "/sys", "/boot"];
/// Searched after the configured directories.
const SYSTEM_PATH: [&str; 3] = ["/usr/local/bin", "/usr/bin", "/bin"];
const MAX_SNAPSHOT: usize = 16 * 1024 * 1024;

pub(super) fn workspace_supported(root: &Path) -> bool {
    TOOLCHAIN_MOUNTS
        .iter()
        .all(|(_, mount)| !root.starts_with(mount) && !Path::new(mount).starts_with(root))
}

pub(super) struct Sandbox {
    command: Command,
    /// The projected files, kept until the command has finished.
    _snapshot: Option<tempfile::TempDir>,
    timeout: Duration,
    output_bytes: usize,
}

impl Sandbox {
    pub(super) fn prepare(
        workspace: &Workspace,
        request: super::Request,
        project_workspace: bool,
        scope: &ProcessScope,
    ) -> Result<(Plan, Option<ApprovalSubject>, Self)> {
        ensure!(
            !request.argv.is_empty()
                && request.argv.len() <= super::MAX_ARGUMENTS
                && request.argv.iter().all(|arg| super::valid_argument(arg)),
            "command requires a bounded argument vector"
        );
        match scope.mode {
            ProcessMode::Projection => {
                let (plan, sandbox) =
                    Self::projection(workspace, request, project_workspace, scope)?;
                Ok((plan, None, sandbox))
            }
            ProcessMode::Workspace => {
                let (plan, subject, sandbox) = Self::in_workspace(workspace, request, scope)?;
                Ok((plan, Some(subject), sandbox))
            }
        }
    }

    fn projection(
        workspace: &Workspace,
        request: super::Request,
        project_workspace: bool,
        scope: &ProcessScope,
    ) -> Result<(Plan, Self)> {
        ensure!(
            workspace_supported(workspace.root()),
            "workspace overlaps the system toolchain mounts"
        );
        ensure!(
            request.cwd.is_none(),
            "cwd applies when the policy runs commands in the workspace"
        );
        let executable = &request.argv[0];
        ensure!(
            super::valid_executable(executable),
            "select an executable from /usr/bin by its basename"
        );
        ensure!(
            Path::new("/usr/bin").join(executable).is_file(),
            "executable does not exist in /usr/bin"
        );
        let snapshot = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir()?;
        let mut size = 0;
        let mut count = 0;
        let mut digest = Sha256::new();
        let paths = if project_workspace {
            workspace.list(Path::new(""))?
        } else {
            Vec::new()
        };
        for path in paths {
            let Ok(Some(file)) = workspace.read_version(&path) else {
                continue;
            };
            size += file.bytes.len();
            ensure!(
                size <= MAX_SNAPSHOT,
                "workspace projection exceeds 16 MiB. Narrow the workspace exclusions or run the test yourself"
            );
            let destination = snapshot.path().join(&path);
            fs::create_dir_all(destination.parent().context("invalid workspace path")?)?;
            fs::write(&destination, &file.bytes)?;
            fs::set_permissions(
                &destination,
                Permissions::from_mode(0o600 | (file.mode & 0o100)),
            )?;
            digest.update(path.as_os_str().as_encoded_bytes());
            digest.update([0]);
            digest.update(Sha256::digest(&file.bytes));
            count += 1;
        }
        let mode = if request.scratch {
            "writable disposable copy"
        } else {
            "read-only copy"
        };
        let timeout = scope.settings.timeout_seconds;
        let plan = Plan {
            effect: Effect::Process,
            target: workspace.root().display().to_string(),
            preview: format!(
                "/usr/bin/{}\nArguments: {}\nWorkspace: {count} files, {size} bytes, {mode}\nSnapshot SHA-256: {:x}\nNetwork disabled · system toolchain only · {timeout} second timeout",
                executable,
                serde_json::to_string(&request.argv[1..])?,
                digest.finalize(),
            ),
        };
        let mut command = isolated_command(snapshot.path(), request.scratch);
        if request.scratch {
            command.args([
                "/usr/bin/sh",
                "-c",
                "/usr/bin/cp -R /input/. /work/ && cd /work && exec \"$@\"",
                "alsvith-sandbox",
            ]);
        }
        command
            .arg(format!("/usr/bin/{executable}"))
            .args(&request.argv[1..]);
        Ok((
            plan,
            Self {
                command,
                _snapshot: Some(snapshot),
                timeout: Duration::from_secs(timeout.into()),
                output_bytes: scope.settings.output_bytes,
            },
        ))
    }

    fn in_workspace(
        workspace: &Workspace,
        request: super::Request,
        scope: &ProcessScope,
    ) -> Result<(Plan, ApprovalSubject, Self)> {
        ensure!(
            !request.scratch,
            "scratch applies when commands run on a copy. This policy runs them in the workspace"
        );
        let settings = &scope.settings;
        let root = workspace
            .root()
            .canonicalize()
            .context("resolve the workspace folder")?;
        let home = std::env::home_dir().filter(|home| home.is_absolute());
        ensure!(
            root.parent().is_some()
                && !home.as_ref().is_some_and(|home| home.starts_with(&root))
                && SYSTEM_ROOTS.iter().all(|system| {
                    !root.starts_with(system) && !Path::new(system).starts_with(&root)
                }),
            "commands cannot run in a workspace that contains the home directory or system folders. Select a project folder"
        );
        let directory = match &request.cwd {
            Some(cwd) => {
                let directory = inside(&root, &root, cwd)
                    .with_context(|| format!("cwd {cwd:?} is not a workspace folder"))?;
                ensure!(directory.is_dir(), "cwd {cwd:?} is not a workspace folder");
                directory
            }
            None => root.clone(),
        };
        let search: Vec<PathBuf> = settings
            .path
            .iter()
            .filter_map(|path| host_path(path))
            .chain(SYSTEM_PATH.map(PathBuf::from))
            .collect();
        let executable = program(&root, &directory, &request.argv[0], &search)?;

        let mut command = confined(scope.network);
        mount_system(&mut command, scope.network, home.as_deref());
        let Shared {
            readable,
            writable,
            protected,
            hidden,
        } = mount_configured(&mut command, &root, settings);
        command
            .args(["--remount-ro", "/", "--chdir"])
            .arg(&directory);
        for (name, value) in environment(home.as_deref(), &search, settings) {
            command.args(["--setenv", &name, &value]);
        }
        command.args([
            "--",
            "/usr/bin/prlimit",
            "--nofile=4096:4096",
            "--nproc=4096:4096",
            "--core=0:0",
            "--",
        ]);
        command.arg(&executable).args(&request.argv[1..]);

        let relative = directory
            .strip_prefix(&root)
            .ok()
            .filter(|path| !path.as_os_str().is_empty())
            .map_or_else(|| ".".into(), |path| path.display().to_string());
        let timeout = settings.timeout_seconds;
        let mut preview = format!(
            "{}\nArguments: {}\nFolder: {relative}\nRuns in the workspace itself. Files it changes stay changed",
            executable.display(),
            serde_json::to_string(&request.argv[1..])?,
        );
        for (label, paths) in [
            ("Read-only in the workspace", &protected),
            ("Hidden in the workspace", &hidden),
            ("Also readable", &readable),
            ("Also writable", &writable),
        ] {
            if !paths.is_empty() {
                preview.push_str(&format!("\n{label}: {}", paths.join(", ")));
            }
        }
        preview.push_str(&format!(
            "\nNetwork {} · {timeout} second timeout",
            if scope.network { "enabled" } else { "disabled" }
        ));
        let plan = Plan {
            effect: Effect::Process,
            target: root.display().to_string(),
            preview,
        };
        let mut digest = Sha256::new();
        serde_json::to_writer(
            &mut digest,
            &(
                "workspace command",
                &executable,
                &request.argv[1..],
                &relative,
                scope.network,
            ),
        )?;
        let subject = ApprovalSubject {
            fingerprint: format!("{:x}", digest.finalize()),
            summary: format!("Run {} in the workspace", request.argv.join(" ")),
        };
        Ok((
            plan,
            subject,
            Self {
                command,
                _snapshot: None,
                timeout: Duration::from_secs(timeout.into()),
                output_bytes: settings.output_bytes,
            },
        ))
    }

    pub(super) async fn execute(self, cancel: CancellationToken) -> ActionResult {
        match self.run(cancel).await {
            Ended::Exited(status, streams) => ActionResult::Completed {
                content: format!("Command status: {status}\n{streams}"),
                source: "isolated process".into(),
                images: Vec::new(),
            },
            Ended::Stopped(reason, streams) => {
                ActionResult::Rejected(format!("The command was {reason}.\n{streams}"))
            }
            Ended::NotStarted(reason) => ActionResult::Rejected(reason),
            Ended::Unconfirmed(reason) => ActionResult::Uncertain(reason),
        }
    }

    /// Start the command and hand it over to be followed in the background.
    pub(super) fn spawn(mut self) -> std::result::Result<super::background::Spawned, String> {
        let child = self
            .command
            .spawn()
            .map_err(|error| format!("failed to launch the isolated command: {error}"))?;
        Ok(super::background::Spawned {
            child,
            snapshot: self._snapshot,
            timeout: self.timeout,
        })
    }

    pub(super) async fn run(mut self, cancel: CancellationToken) -> Ended {
        if cancel.is_cancelled() {
            return Ended::NotStarted("command cancelled before launch".into());
        }
        let mut child = match self.command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return Ended::NotStarted(format!(
                    "failed to launch the isolated command: {error}"
                ));
            }
        };
        let Some(stdout) = child.stdout.take() else {
            return Ended::Unconfirmed("missing isolated command output pipe".into());
        };
        let Some(stderr) = child.stderr.take() else {
            return Ended::Unconfirmed("missing isolated command diagnostic pipe".into());
        };
        let limit = self.output_bytes;
        let mut stdout = tokio::spawn(capped_read(stdout, limit));
        let mut stderr = tokio::spawn(capped_read(stderr, limit));
        let finished = tokio::select! {
            _ = cancel.cancelled() => Err("cancelled".to_owned()),
            status = tokio::time::timeout(self.timeout, child.wait()) => match status {
                Ok(Ok(status)) => Ok(status),
                Ok(Err(error)) => Err(format!("could not be observed: {error}")),
                Err(_) => Err(format!(
                    "stopped after the {} second limit",
                    self.timeout.as_secs()
                )),
            },
        };
        if finished.is_err() {
            let _ = child.start_kill();
            if !matches!(
                tokio::time::timeout(Duration::from_secs(3), child.wait()).await,
                Ok(Ok(_))
            ) {
                return Ended::Unconfirmed("could not confirm isolated command termination".into());
            }
        }
        // Ending the sandbox ends every process in it, so both pipes close.
        let mut output = Vec::new();
        for stream in [&mut stdout, &mut stderr] {
            match tokio::time::timeout(Duration::from_secs(3), stream).await {
                Ok(Ok(Ok(text))) => output.push(text),
                _ => output.push("[output could not be read]".into()),
            }
        }
        let streams = Streams {
            stderr: output.pop().unwrap_or_default(),
            stdout: output.pop().unwrap_or_default(),
        };
        match finished {
            Ok(status) => Ended::Exited(status, streams),
            Err(reason) => Ended::Stopped(reason, streams),
        }
    }
}

/// What a command wrote before it ended.
pub(super) struct Streams {
    stdout: String,
    stderr: String,
}

impl std::fmt::Display for Streams {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "stdout:\n{}\nstderr:\n{}",
            self.stdout, self.stderr
        )
    }
}

impl Streams {
    /// What the command wrote to standard output.
    pub(super) fn stdout(&self) -> &str {
        &self.stdout
    }

    /// The output without a heading for a stream that stayed empty.
    pub(super) fn written(&self) -> String {
        let mut text = String::new();
        for (label, stream) in [("stdout", &self.stdout), ("stderr", &self.stderr)] {
            if !stream.trim().is_empty() {
                text.push_str(&format!("{label}:\n{}\n", stream.trim_end()));
            }
        }
        text
    }
}

/// How a launched command ended, with its captured output where there is any.
pub(super) enum Ended {
    Exited(std::process::ExitStatus, Streams),
    /// Stopped at the time limit or by cancellation. Holds the reason.
    Stopped(String, Streams),
    NotStarted(String),
    /// The command may still be running.
    Unconfirmed(String),
}

/// Resolve `relative` under `base` and confirm the result stays inside `root`.
/// Find the program a command names: a file in the workspace, or a program on the search path.
fn program(root: &Path, directory: &Path, name: &str, search: &[PathBuf]) -> Result<PathBuf> {
    if name.contains('/') {
        let program = inside(root, directory, name).with_context(|| {
            format!("{name:?} is not a program inside the workspace. Name a program or give a workspace-relative path")
        })?;
        ensure!(program.is_file(), "{name:?} is not a file in the workspace");
        return Ok(program);
    }
    ensure!(
        super::valid_executable(name),
        "name a program or give a workspace-relative path to one"
    );
    search
        .iter()
        .map(|directory| directory.join(name))
        .find(|program| program.is_file())
        .with_context(|| format!("{name} was not found. Add its folder to execution.process.path"))
}

/// Mount the system read-only, with an empty temporary folder and an empty home folder.
fn mount_system(command: &mut Command, network: bool, home: Option<&Path>) {
    command.args(["--ro-bind", "/usr", "/usr"]);
    for system in ["/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32"] {
        match fs::read_link(system) {
            Ok(target) => {
                command.arg("--symlink").arg(target).arg(system);
            }
            Err(_) if Path::new(system).is_dir() => {
                command.args(["--ro-bind", system, system]);
            }
            Err(_) => {}
        }
    }
    command.args(["--ro-bind-try", "/etc", "/etc"]);
    if network {
        // The resolver configuration is often a link into this folder.
        command.args([
            "--ro-bind-try",
            "/run/systemd/resolve",
            "/run/systemd/resolve",
        ]);
    }
    command.args(["--dev", "/dev", "--proc", "/proc", "--tmpfs", "/tmp"]);
    if let Some(home) = home {
        // An empty home that lasts for this command. Configured paths appear inside it.
        command.arg("--tmpfs").arg(home);
    }
}

/// The configured paths that a command's sandbox holds, as the settings spell them.
struct Shared<'a> {
    readable: Vec<&'a str>,
    writable: Vec<&'a str>,
    protected: Vec<&'a str>,
    hidden: Vec<&'a str>,
}

/// Mount the configured host paths and the workspace. Later mounts cover earlier ones, so the
/// protected and hidden workspace paths come after the workspace itself.
fn mount_configured<'a>(
    command: &mut Command,
    root: &Path,
    settings: &'a ProcessSettings,
) -> Shared<'a> {
    let mut shared = Shared {
        readable: Vec::new(),
        writable: Vec::new(),
        protected: Vec::new(),
        hidden: Vec::new(),
    };
    for path in settings.path.iter().chain(&settings.read) {
        if let Some(host) = host_path(path) {
            command.arg("--ro-bind-try").arg(&host).arg(&host);
            shared.readable.push(path);
        }
    }
    for path in &settings.write {
        if let Some(host) = host_path(path) {
            command.arg("--bind-try").arg(&host).arg(&host);
            shared.writable.push(path);
        }
    }
    command.arg("--bind").arg(root).arg(root);
    for path in &settings.protect {
        if let Ok(target) = inside(root, root, path) {
            command.arg("--ro-bind").arg(&target).arg(&target);
            shared.protected.push(path);
        }
    }
    for path in &settings.hide {
        let Ok(target) = inside(root, root, path) else {
            continue;
        };
        if target.is_dir() {
            command.arg("--tmpfs").arg(&target);
            command.arg("--remount-ro").arg(&target);
        } else {
            command.args(["--ro-bind", "/dev/null"]).arg(&target);
        }
        shared.hidden.push(path);
    }
    shared
}

/// A language server in the sandbox: it reads the workspace, changes only the `writable`
/// folders in it, and has no network. Programs, folders and variables come from
/// `execution.process`, as for workspace commands.
pub(crate) fn language_server(
    root: &Path,
    argv: &[String],
    writable: &[String],
    variables: &std::collections::BTreeMap<String, String>,
    settings: &ProcessSettings,
) -> Result<Command> {
    let root = root
        .canonicalize()
        .context("resolve the workspace folder")?;
    let home = std::env::home_dir().filter(|home| home.is_absolute());
    ensure!(
        root.parent().is_some()
            && !home.as_ref().is_some_and(|home| home.starts_with(&root))
            && SYSTEM_ROOTS.iter().all(|system| {
                !root.starts_with(system) && !Path::new(system).starts_with(&root)
            }),
        "language servers cannot run contained in a workspace that contains the home directory or system folders"
    );
    let search: Vec<PathBuf> = settings
        .path
        .iter()
        .filter_map(|path| host_path(path))
        .chain(SYSTEM_PATH.map(PathBuf::from))
        .collect();
    let executable = program(&root, &root, &argv[0], &search)?;

    let mut command = confined(false);
    mount_system(&mut command, false, home.as_deref());
    for path in settings.path.iter().chain(&settings.read) {
        if let Some(host) = host_path(path) {
            command.arg("--ro-bind-try").arg(&host).arg(&host);
        }
    }
    for path in &settings.write {
        if let Some(host) = host_path(path) {
            command.arg("--bind-try").arg(&host).arg(&host);
        }
    }
    command.arg("--ro-bind").arg(&root).arg(&root);
    for path in writable {
        let folder = root.join(path);
        fs::create_dir_all(&folder)
            .with_context(|| format!("create the writable folder {path:?} in the workspace"))?;
        let folder = inside(&root, &root, path)?;
        command.arg("--bind").arg(&folder).arg(&folder);
    }
    for path in &settings.hide {
        let Ok(target) = inside(&root, &root, path) else {
            continue;
        };
        if target.is_dir() {
            command.arg("--tmpfs").arg(&target);
            command.arg("--remount-ro").arg(&target);
        } else {
            command.args(["--ro-bind", "/dev/null"]).arg(&target);
        }
    }
    command.args(["--remount-ro", "/", "--chdir"]).arg(&root);
    let mut environment = environment(home.as_deref(), &search, settings);
    environment.extend(variables.clone());
    for (name, value) in environment {
        command.args(["--setenv", &name, &value]);
    }
    command.args([
        "--",
        "/usr/bin/prlimit",
        "--nofile=4096:4096",
        "--nproc=4096:4096",
        "--core=0:0",
        "--",
    ]);
    command.arg(&executable).args(&argv[1..]);
    command.stdin(Stdio::piped());
    Ok(command)
}

/// The variables a workspace command starts with. Configured values replace the fixed ones.
fn environment(
    home: Option<&Path>,
    search: &[PathBuf],
    settings: &ProcessSettings,
) -> Vec<(String, String)> {
    let path = search
        .iter()
        .filter_map(|directory| directory.to_str())
        .collect::<Vec<_>>()
        .join(":");
    let home = home.and_then(Path::to_str).unwrap_or("/tmp").to_owned();
    let mut variables = vec![
        ("HOME".to_owned(), home),
        ("PATH".to_owned(), path),
        ("LC_ALL".to_owned(), "C.UTF-8".to_owned()),
        ("TMPDIR".to_owned(), "/tmp".to_owned()),
        ("TERM".to_owned(), "dumb".to_owned()),
    ];
    for name in &settings.pass_env {
        if let Ok(value) = std::env::var(name) {
            variables.push((name.clone(), value));
        }
    }
    variables.extend(settings.env.clone());
    variables
}

fn inside(root: &Path, base: &Path, relative: &str) -> Result<PathBuf> {
    let path = Path::new(relative);
    ensure!(
        path.components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir)),
        "use a path below the workspace folder"
    );
    let resolved = base.join(path).canonicalize()?;
    if !resolved.starts_with(root) {
        bail!("the path leaves the workspace folder");
    }
    Ok(resolved)
}

/// The namespace and privilege limits shared by every command.
fn confined(network: bool) -> Command {
    let mut cmd = Command::new(BWRAP);
    cmd.env_clear()
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .args([
            "--unshare-all",
            "--unshare-user",
            "--disable-userns",
            "--die-with-parent",
            "--new-session",
            "--clearenv",
            "--cap-drop",
            "ALL",
        ]);
    if network {
        cmd.arg("--share-net");
    }
    cmd
}

fn isolated_command(snapshot: &Path, scratch: bool) -> Command {
    let mut cmd = confined(false);
    for (option, mount) in TOOLCHAIN_MOUNTS {
        cmd.args([option, mount, mount]);
    }
    cmd.args([
        "--symlink",
        "usr/bin",
        "/bin",
        "--symlink",
        "usr/lib",
        "/lib",
        "--symlink",
        "usr/lib64",
        "/lib64",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--remount-ro",
        "/proc",
        "--size",
        "16777216",
        "--tmpfs",
        "/tmp",
        "--setenv",
        "HOME",
        "/tmp",
        "--setenv",
        "PATH",
        "/usr/bin:/bin",
        "--setenv",
        "LC_ALL",
        "C.UTF-8",
    ]);
    cmd.arg("--ro-bind")
        .arg(snapshot)
        .arg(if scratch { "/input" } else { "/work" });
    if scratch {
        cmd.args(["--size", "33554432", "--tmpfs", "/work"]);
    }
    cmd.args([
        "--chdir",
        "/work",
        "--remount-ro",
        "/",
        "--",
        "/usr/bin/prlimit",
        "--nofile=128:128",
        "--nproc=128:128",
        "--fsize=8388608:8388608",
        "--as=2147483648:2147483648",
        "--core=0:0",
        "--",
    ]);
    cmd
}

pub(super) async fn probe() -> bool {
    let Ok(snapshot) = tempfile::tempdir() else {
        return false;
    };
    let mut command = isolated_command(snapshot.path(), false);
    command.arg("/usr/bin/true");
    matches!(tokio::time::timeout(Duration::from_secs(3), command.output()).await, Ok(Ok(output)) if output.status.success())
}

async fn capped_read(
    mut stream: impl tokio::io::AsyncRead + Unpin,
    limit: usize,
) -> std::io::Result<String> {
    let mut capture = Capture::new(limit);
    let mut buffer = [0; 4096];
    loop {
        let size = stream.read(&mut buffer).await?;
        if size == 0 {
            return Ok(capture.text());
        }
        capture.push(&buffer[..size]);
    }
}
