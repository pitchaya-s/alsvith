use std::{collections::BTreeSet, env, path::Path, process::Stdio};

use anyhow::{Context, Result, ensure};
use tokio::process::{Child, Command};

use crate::mcp::config::{ServerConfig, validate_reference};

const DEFAULT_ENV: &[&str] = &[
    "HOME",
    "LANG",
    "PATH",
    "TEMP",
    "TMP",
    "TMPDIR",
    "XDG_CACHE_HOME",
    #[cfg(windows)]
    "APPDATA",
    #[cfg(windows)]
    "LOCALAPPDATA",
    #[cfg(windows)]
    "PATHEXT",
    #[cfg(windows)]
    "SystemRoot",
    #[cfg(windows)]
    "USERPROFILE",
];

pub(in crate::mcp) fn validate_stdio(config: &ServerConfig, command: &[String]) -> Result<()> {
    ensure!(
        command.len() <= 128
            && command.first().is_some_and(|program| {
                !program.trim().is_empty()
                    && !program.chars().any(crate::tools::unsafe_display_character)
            }),
        "MCP command must be a list with an executable and up to 127 arguments"
    );
    ensure!(
        command
            .iter()
            .all(|argument| argument.len() <= 16 * 1024 && !argument.contains('\0')),
        "invalid MCP command argument"
    );
    if let Some(cwd) = &config.cwd {
        ensure!(
            cwd.to_str().is_some_and(|cwd| {
                !cwd.is_empty() && cwd.len() <= 4096 && !cwd.chars().any(char::is_control)
            }),
            "invalid MCP working directory"
        );
    }
    let mut names = BTreeSet::new();
    for name in config
        .env
        .keys()
        .chain(&config.env_vars)
        .chain(config.env_credentials.keys())
    {
        ensure!(
            valid_environment_name(name),
            "invalid MCP environment variable name"
        );
        let identifier = if cfg!(windows) {
            name.to_ascii_uppercase()
        } else {
            name.clone()
        };
        ensure!(
            names.insert(identifier),
            "MCP environment variable {name:?} is configured more than once"
        );
    }
    ensure!(
        names.len() <= 64,
        "configure at most 64 MCP environment variables"
    );
    for value in config.env.values() {
        ensure!(
            valid_environment_value(value),
            "invalid MCP environment value"
        );
    }
    for reference in config.env_credentials.values() {
        validate_reference(reference)?;
    }
    Ok(())
}

fn valid_environment_name(name: &str) -> bool {
    name.len() <= 128
        && name
            .bytes()
            .next()
            .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

fn valid_environment_value(value: &str) -> bool {
    value.len() <= 16 * 1024 && !value.contains('\0')
}

pub(super) async fn command(
    config: &ServerConfig,
    args: &[String],
    base: &Path,
) -> Result<Command> {
    let base = std::path::absolute(base).context("resolve MCP working directory")?;
    let directory = config
        .cwd
        .as_ref()
        .map_or_else(|| base.clone(), |cwd| base.join(cwd));
    let mut command = if Path::new(&args[0]).is_absolute() || !args[0].contains(['/', '\\']) {
        Command::new(&args[0])
    } else {
        Command::new(directory.join(&args[0]))
    };
    command
        .current_dir(directory)
        .args(&args[1..])
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    for name in DEFAULT_ENV
        .iter()
        .copied()
        .chain(config.env_vars.iter().map(String::as_str))
    {
        if let Some(value) = env::var_os(name) {
            command.env(name, value);
        }
    }
    command.envs(&config.env);
    if !config.env_credentials.is_empty() {
        let references = config.env_credentials.clone();
        let values = tokio::task::spawn_blocking(move || {
            references
                .into_iter()
                .map(|(name, reference)| {
                    let value = crate::credentials::resolve(&reference).map_err(|_| {
                        anyhow::anyhow!("MCP environment credential for {name:?} is unavailable")
                    })?;
                    ensure!(
                        valid_environment_value(&value),
                        "invalid MCP environment credential value for {name:?}"
                    );
                    Ok((name, value))
                })
                .collect::<Result<Vec<_>>>()
        })
        .await
        .context("MCP environment credential lookup failed")??;
        command.envs(values);
    }
    Ok(command)
}

pub(super) struct Process {
    pub(super) child: Child,
    #[cfg(unix)]
    group: Option<rustix::process::Pid>,
}

impl Process {
    pub(super) fn start(command: &mut Command) -> Result<Self> {
        let child = command.spawn().context("could not start MCP command")?;
        Ok(Self {
            #[cfg(unix)]
            group: child
                .id()
                .and_then(|id| i32::try_from(id).ok())
                .and_then(rustix::process::Pid::from_raw),
            child,
        })
    }

    pub(super) async fn stop(mut self) {
        self.kill();
        let _ = self.child.wait().await;
    }

    fn kill(&mut self) {
        // Signal descendants before waiting on the group leader. The leader
        // is unreaped here, so its process group ID cannot have been reused.
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.child.start_kill();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}
