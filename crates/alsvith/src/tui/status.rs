//! Status modules whose text comes from outside the conversation: the workspace's Git branch
//! and commands of your own.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

use alsvith_local::config::StatusCommand;
use anyhow::{Context, Result, ensure};
use tokio::process::Command;
use uuid::Uuid;

use crate::safe_text;

/// How often the branch is read again.
const BRANCH_INTERVAL: Duration = Duration::from_secs(2);
/// The most characters a module shows.
const MAX_CHARS: usize = 80;
/// The most output read from a command.
const MAX_OUTPUT_BYTES: usize = 4096;

/// What the status modules of each open conversation last showed.
#[derive(Default)]
pub(super) struct StatusSources {
    values: BTreeMap<(Uuid, String), String>,
    due: BTreeMap<(Uuid, String), Instant>,
    running: BTreeSet<(Uuid, String)>,
    branch: Option<Branch>,
    /// How many background processes the shown conversation had at the last look.
    processes: usize,
}

struct Branch {
    root: PathBuf,
    read_at: Instant,
    name: Option<String>,
}

/// A command that is due to run for the conversation `view`.
pub(super) struct DueCommand {
    pub view: Uuid,
    pub name: String,
    pub command: StatusCommand,
}

impl StatusSources {
    /// The text of the command module `name` in the conversation `view`.
    pub(super) fn value(&self, view: Uuid, name: &str) -> Option<&str> {
        self.values
            .get(&(view, name.to_owned()))
            .map(String::as_str)
    }

    /// The commands of `view` that are shown and due, marked as running.
    pub(super) fn due<'a>(
        &mut self,
        view: Uuid,
        commands: impl Iterator<Item = (&'a String, &'a StatusCommand)>,
        now: Instant,
    ) -> Vec<DueCommand> {
        let mut due = Vec::new();
        for (name, command) in commands {
            let key = (view, name.clone());
            if self.running.contains(&key) || self.due.get(&key).is_some_and(|at| now < *at) {
                continue;
            }
            self.due.insert(
                key.clone(),
                now + Duration::from_secs(command.interval_seconds.into()),
            );
            self.running.insert(key);
            due.push(DueCommand {
                view,
                name: name.clone(),
                command: command.clone(),
            });
        }
        due
    }

    /// Records what a command printed, and reports whether the text changed.
    pub(super) fn finished(&mut self, view: Uuid, name: String, result: Result<String>) -> bool {
        let key = (view, name);
        self.running.remove(&key);
        let text = match result {
            Ok(text) => text,
            Err(_) => format!("{} unavailable", key.1),
        };
        self.values.insert(key, text.clone()) != Some(text)
    }

    /// Forgets a closed conversation.
    pub(super) fn forget(&mut self, view: Uuid) {
        self.values.retain(|(owner, _), _| *owner != view);
        self.due.retain(|(owner, _), _| *owner != view);
        self.running.retain(|(owner, _)| *owner != view);
    }

    /// The branch checked out in `root`, read again when it is older than a moment. Reports
    /// whether it changed.
    pub(super) fn refresh_branch(&mut self, root: Option<&Path>, now: Instant) -> bool {
        let Some(root) = root else {
            return self
                .branch
                .take()
                .is_some_and(|branch| branch.name.is_some());
        };
        if let Some(branch) = &self.branch
            && branch.root == root
            && now < branch.read_at + BRANCH_INTERVAL
        {
            return false;
        }
        let name = git_branch(root);
        let changed = self
            .branch
            .as_ref()
            .is_none_or(|branch| branch.root != root || branch.name != name);
        self.branch = Some(Branch {
            root: root.to_owned(),
            read_at: now,
            name,
        });
        changed
    }

    pub(super) fn branch(&self) -> Option<&str> {
        self.branch.as_ref()?.name.as_deref()
    }

    /// Note how many background processes run. Returns whether the number changed.
    pub(super) fn refresh_processes(&mut self, running: usize) -> bool {
        std::mem::replace(&mut self.processes, running) != running
    }
}

/// The branch checked out in the Git repository at `root`, or the start of the commit when no
/// branch is. A worktree's `.git` file names the folder that holds its `HEAD`.
pub(super) fn git_branch(root: &Path) -> Option<String> {
    let dot_git = root.join(".git");
    let folder = if dot_git.is_file() {
        let pointer = std::fs::read_to_string(&dot_git).ok()?;
        let target = pointer.strip_prefix("gitdir:")?.trim();
        root.join(target)
    } else {
        dot_git
    };
    let head = std::fs::read_to_string(folder.join("HEAD")).ok()?;
    let head = head.trim();
    let name = match head.strip_prefix("ref:") {
        Some(reference) => reference
            .trim()
            .strip_prefix("refs/heads/")
            .unwrap_or(reference.trim())
            .to_owned(),
        None if head.len() >= 7 && head.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            head[..7].to_owned()
        }
        None => return None,
    };
    let name = safe_text(&name);
    (!name.is_empty()).then(|| shorten(&name))
}

/// Runs a status command in `directory` and returns the first line it prints.
pub(super) async fn run(
    command: &StatusCommand,
    directory: Option<PathBuf>,
    variables: Vec<(&'static str, String)>,
) -> Result<String> {
    let (program, arguments) = command
        .argv
        .split_first()
        .context("the status command is empty")?;
    let mut process = Command::new(program);
    process
        .args(arguments)
        .envs(variables)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(directory) = directory {
        process.current_dir(directory);
    }
    let timeout = Duration::from_secs(command.timeout_seconds.into());
    let output = tokio::time::timeout(timeout, process.output())
        .await
        .context("the status command timed out")?
        .with_context(|| format!("start {program:?}"))?;
    ensure!(output.status.success(), "the status command failed");
    let printed = &output.stdout[..output.stdout.len().min(MAX_OUTPUT_BYTES)];
    let printed = String::from_utf8_lossy(printed);
    let line = printed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default();
    Ok(shorten(&safe_text(line)))
}

fn shorten(text: &str) -> String {
    match text.char_indices().nth(MAX_CHARS) {
        Some((cut, _)) => format!("{}…", &text[..cut]),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_branch_comes_from_head_in_a_repository_or_a_worktree() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(git_branch(root.path()), None);
        std::fs::create_dir(root.path().join(".git")).unwrap();
        std::fs::write(
            root.path().join(".git/HEAD"),
            "ref: refs/heads/feature/status\n",
        )
        .unwrap();
        assert_eq!(git_branch(root.path()).as_deref(), Some("feature/status"));
        std::fs::write(
            root.path().join(".git/HEAD"),
            "0123456789abcdef0123456789abcdef01234567\n",
        )
        .unwrap();
        assert_eq!(git_branch(root.path()).as_deref(), Some("0123456"));

        let worktree = tempfile::tempdir().unwrap();
        std::fs::write(
            worktree.path().join(".git"),
            format!("gitdir: {}\n", root.path().join(".git").display()),
        )
        .unwrap();
        std::fs::write(root.path().join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(git_branch(worktree.path()).as_deref(), Some("main"));
    }

    #[test]
    fn a_command_is_due_once_per_interval_and_while_it_is_not_running() {
        let mut sources = StatusSources::default();
        let view = Uuid::new_v4();
        let command = StatusCommand {
            argv: vec!["true".into()],
            interval_seconds: 10,
            timeout_seconds: 2,
        };
        let commands = BTreeMap::from([("build".to_owned(), command)]);
        let start = Instant::now();
        assert_eq!(sources.due(view, commands.iter(), start).len(), 1);
        assert!(sources.due(view, commands.iter(), start).is_empty());
        assert!(sources.finished(view, "build".into(), Ok("ok".into())));
        assert!(!sources.finished(view, "build".into(), Ok("ok".into())));
        assert!(
            sources
                .due(view, commands.iter(), start + Duration::from_secs(5))
                .is_empty()
        );
        assert_eq!(
            sources
                .due(view, commands.iter(), start + Duration::from_secs(10))
                .len(),
            1
        );
        assert!(sources.finished(view, "build".into(), Err(anyhow::anyhow!("failed"))));
        assert_eq!(sources.value(view, "build"), Some("build unavailable"));
        sources.forget(view);
        assert_eq!(sources.value(view, "build"), None);
    }
}
