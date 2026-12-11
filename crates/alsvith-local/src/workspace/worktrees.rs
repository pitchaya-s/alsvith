mod process;

use std::{
    ffi::OsStr,
    fs::File,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::store::{private_directory, private_file};

use process::{checkout_git, git};

const BRANCH_PREFIX: &str = "alsvith/";

/// Operator-owned worktrees for one repository and Alsvith data directory.
pub struct Worktrees {
    root: PathBuf,
    common: PathBuf,
    selected_subdirectory: PathBuf,
    directory: PathBuf,
}

#[derive(Debug, Serialize)]
pub struct Worktree {
    pub name: String,
    pub path: PathBuf,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub locked: bool,
    pub prunable: bool,
}

/// Holds a shared lease while this invocation uses a named checkout.
pub struct WorktreeSession {
    pub workspace: PathBuf,
    _lease: File,
}

impl Worktrees {
    pub async fn open(source: &Path, data_dir: &Path) -> Result<Self> {
        let source = source
            .canonicalize()
            .context("open the worktree source directory")?;
        let root = repository_path(&source, "--show-toplevel")
            .await
            .context("select a folder inside a Git checkout")?;
        let selected_subdirectory = source
            .strip_prefix(&root)
            .context("the selected directory is outside the Git checkout")?
            .to_owned();
        let common = repository_path(&root, "--git-common-dir").await?;
        let digest = Sha256::digest(common.as_os_str().as_encoded_bytes());
        private_directory(data_dir)?;
        let storage = data_dir.canonicalize()?.join("worktrees");
        private_directory(&storage)?;
        let directory = storage.join(format!("{digest:x}"));
        private_directory(&directory)?;
        Ok(Self {
            root,
            common,
            selected_subdirectory,
            directory,
        })
    }

    pub async fn list(&self) -> Result<Vec<Worktree>> {
        let output = git(&self.root, ["worktree", "list", "--porcelain", "-z"])
            .await?
            .success()?;
        Ok(self.parse(&output))
    }

    pub async fn create(&self, name: &str, base: Option<&str>) -> Result<Worktree> {
        validate_name(name)?;
        let _lock = self.lock_operations().await?;
        self.create_or_open(name, base).await
    }

    pub async fn session(&self, name: &str) -> Result<WorktreeSession> {
        validate_name(name)?;
        let _lock = self.lock_operations().await?;
        let worktree = self.create_or_open(name, None).await?;
        self.lease_session(worktree)
    }

    pub(crate) async fn create_session(&self, name: &str, commit: &str) -> Result<WorktreeSession> {
        validate_name(name)?;
        let _lock = self.lock_operations().await?;
        ensure!(
            repository_path(&self.root, "--git-common-dir").await? == self.common,
            "the source Git repository changed"
        );
        let worktree = self.create_or_open(name, Some(commit)).await?;
        self.lease_session(worktree)
    }

    pub(crate) async fn existing_session(&self, name: &str) -> Result<WorktreeSession> {
        validate_name(name)?;
        let _lock = self.lock_operations().await?;
        let worktree = self
            .find(name)
            .await?
            .with_context(|| format!("the child worktree {name:?} is missing"))?;
        self.ensure_checkout(&worktree).await?;
        self.lease_session(worktree)
    }

    fn lease_session(&self, worktree: Worktree) -> Result<WorktreeSession> {
        let name = &worktree.name;
        let workspace = self.workspace_in(&worktree.path)?;
        let lease = self.lease(name)?;
        lease
            .try_lock_shared()
            .with_context(|| format!("use worktree {name:?}"))?;
        Ok(WorktreeSession {
            workspace,
            _lease: lease,
        })
    }

    pub(crate) fn planned_workspace(&self, name: &str) -> Result<PathBuf> {
        validate_name(name)?;
        Ok(self.directory.join(name).join(&self.selected_subdirectory))
    }

    pub async fn remove(&self, name: &str) -> Result<Worktree> {
        validate_name(name)?;
        let _lock = self.lock_operations().await?;
        let lease = self.lease(name)?;
        lease
            .try_lock()
            .with_context(|| format!("worktree {name:?} is in use"))?;
        let worktree = self
            .find(name)
            .await?
            .with_context(|| format!("no named worktree {name:?}"))?;
        self.ensure_checkout(&worktree).await?;
        ensure!(
            !self.root.starts_with(&worktree.path)
                && !std::env::current_dir()?
                    .canonicalize()?
                    .starts_with(&worktree.path),
            "exit worktree {name:?} before removing it"
        );
        let status = checkout_git(
            &worktree.path,
            [
                "status",
                "--porcelain=v1",
                "-z",
                "--untracked-files=all",
                "--ignored=matching",
                "--ignore-submodules=none",
            ],
        )
        .await?
        .success()?;
        ensure!(
            status.is_empty(),
            "worktree {name:?} contains changes, untracked files, or ignored files"
        );
        let index = git(&worktree.path, ["ls-files", "-v", "-z"])
            .await?
            .success()?;
        ensure!(
            index.split(|&byte| byte == 0).all(|entry| entry
                .first()
                .is_none_or(|&tag| tag != b'S' && !tag.is_ascii_lowercase())),
            "worktree {name:?} has paths marked skip-worktree or assume-unchanged"
        );
        checkout_git(
            &worktree.path,
            [
                OsStr::new("-C"),
                self.root.as_os_str(),
                OsStr::new("worktree"),
                OsStr::new("remove"),
                OsStr::new("--"),
                worktree.path.as_os_str(),
            ],
        )
        .await?
        .success()?;
        Ok(worktree)
    }

    async fn create_or_open(&self, name: &str, base: Option<&str>) -> Result<Worktree> {
        let pending = self.directory.join(format!(".{name}.pending"));
        if let Some(worktree) = self.find(name).await? {
            ensure!(
                base.is_none(),
                "worktree {name:?} exists. Choose a new name to set its starting point"
            );
            self.finish_checkout(&worktree, &pending).await?;
            return Ok(worktree);
        }
        let path = self.directory.join(name);
        match path.symlink_metadata() {
            Ok(_) => bail!("the destination for worktree {name:?} already exists"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).context("inspect the worktree destination"),
        }
        let branch = format!("{BRANCH_PREFIX}{name}");
        let reference = format!("refs/heads/{branch}");
        let exists = git(&self.root, ["show-ref", "--verify", "--quiet", &reference])
            .await?
            .exists()?;
        ensure!(
            !exists || base.is_none(),
            "branch {branch:?} already exists. Choose a new name to set its starting point"
        );
        let start = if exists {
            reference.as_str()
        } else {
            base.unwrap_or("HEAD")
        };
        let commit = self.starting_commit(start).await?;
        let mut arguments = vec![
            "worktree",
            "add",
            "--quiet",
            "--no-checkout",
            "--no-guess-remote",
        ];
        if !exists {
            arguments.extend(["--no-track", "-b", &branch]);
        }
        let target = if exists { branch.as_str() } else { &commit };
        let arguments = arguments.into_iter().map(OsStr::new).chain([
            "--".as_ref(),
            path.as_os_str(),
            target.as_ref(),
        ]);
        private_file(&pending)?;
        git(&self.root, arguments)
            .await?
            .success()
            .context("create the Git worktree")?;
        let worktree = self
            .find(name)
            .await?
            .context("Git did not register the new worktree")?;
        self.finish_checkout(&worktree, &pending).await?;
        Ok(worktree)
    }

    pub(crate) async fn starting_commit(&self, start: &str) -> Result<String> {
        ensure!(
            !start.is_empty() && start.len() <= 1024 && !start.chars().any(char::is_control),
            "invalid Git starting point"
        );
        let commit = git(
            &self.root,
            [
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{start}^{{commit}}"),
            ],
        )
        .await?
        .success()
        .context("resolve the starting commit")?;
        let commit = text_line(&commit)?;
        ensure!(
            valid_commit(commit),
            "Git returned an invalid starting commit"
        );
        if !self.selected_subdirectory.as_os_str().is_empty() {
            let folder = self
                .selected_subdirectory
                .to_str()
                .context("the selected folder must be UTF-8")?;
            let tree = format!("{commit}:{folder}");
            let kind = git(&self.root, ["cat-file", "-t", &tree])
                .await?
                .success()
                .context("the selected workspace folder must exist in the starting commit")?;
            ensure!(
                text_line(&kind)? == "tree",
                "the selected workspace folder must exist in the starting commit"
            );
        }
        Ok(commit.to_owned())
    }

    async fn finish_checkout(&self, worktree: &Worktree, pending: &Path) -> Result<()> {
        self.ensure_checkout(worktree).await?;
        if !pending.try_exists()? {
            return Ok(());
        }

        // Git resolves conditional configuration for the new checkout's own Git directory.
        // An interrupted checkout can retry until the index is written, without overwriting files.
        let index = git(
            &worktree.path,
            ["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )
        .await?
        .success()?;
        let index = Path::new(text_line(&index)?);
        ensure!(index.is_absolute(), "Git reported a relative index path");
        if !index.try_exists()? {
            checkout_git(&worktree.path, ["read-tree", "-m", "-u", "HEAD"])
                .await?
                .success()
                .with_context(|| format!("populate worktree {:?}", worktree.name))?;
        }
        std::fs::remove_file(pending).context("finish worktree creation")?;
        Ok(())
    }

    async fn ensure_checkout(&self, worktree: &Worktree) -> Result<()> {
        ensure!(
            !worktree.prunable,
            "worktree {:?} is missing or stale",
            worktree.name
        );
        let metadata = worktree
            .path
            .symlink_metadata()
            .with_context(|| format!("open worktree {:?}", worktree.name))?;
        ensure!(metadata.is_dir(), "the named worktree must be a directory");
        ensure!(
            repository_path(&worktree.path, "--git-common-dir").await? == self.common,
            "the named worktree belongs to a different Git repository"
        );
        Ok(())
    }

    async fn find(&self, name: &str) -> Result<Option<Worktree>> {
        Ok(self
            .list()
            .await?
            .into_iter()
            .find(|worktree| worktree.name == name))
    }

    fn workspace_in(&self, path: &Path) -> Result<PathBuf> {
        let workspace = path.join(&self.selected_subdirectory);
        let canonical = workspace
            .canonicalize()
            .context("open the workspace in the named checkout")?;
        ensure!(
            canonical == workspace && canonical.is_dir(),
            "the selected folder must be inside the named worktree"
        );
        Ok(canonical)
    }

    fn lease(&self, name: &str) -> Result<File> {
        private_file(&self.directory.join(format!(".{name}.lease")))
    }

    async fn lock_operations(&self) -> Result<File> {
        let lock = private_file(&self.directory.join(".operations.lock"))?;
        tokio::task::spawn_blocking(move || {
            lock.lock().context("lock worktree operations")?;
            Ok(lock)
        })
        .await
        .context("worktree lock worker stopped")?
    }

    fn parse(&self, output: &[u8]) -> Vec<Worktree> {
        let mut worktrees = Vec::new();
        let mut fields = output.split(|&byte| byte == 0);
        while let Some(field) = fields.next() {
            let Some(path) = field
                .strip_prefix(b"worktree ")
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
            else {
                continue;
            };
            let attributes = fields.by_ref().take_while(|field| !field.is_empty());
            let path = PathBuf::from(path);
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if path.parent() != Some(self.directory.as_path()) || validate_name(name).is_err() {
                continue;
            }
            let mut worktree = Worktree {
                name: name.into(),
                path,
                branch: None,
                head: None,
                locked: false,
                prunable: false,
            };
            for attribute in attributes {
                let Ok(attribute) = std::str::from_utf8(attribute) else {
                    continue;
                };
                let (key, value) = attribute.split_once(' ').unwrap_or((attribute, ""));
                match key {
                    "HEAD" if valid_commit(value) => worktree.head = Some(value.into()),
                    "branch" => {
                        worktree.branch =
                            Some(value.strip_prefix("refs/heads/").unwrap_or(value).into())
                    }
                    "locked" => worktree.locked = true,
                    "prunable" => worktree.prunable = true,
                    _ => {}
                }
            }
            worktrees.push(worktree);
        }
        worktrees.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        worktrees
    }
}

async fn repository_path(source: &Path, kind: &str) -> Result<PathBuf> {
    let bytes = git(source, ["rev-parse", "--path-format=absolute", kind])
        .await?
        .success()?;
    let path = Path::new(text_line(&bytes)?);
    ensure!(
        path.is_absolute(),
        "Git reported a relative repository path"
    );
    path.canonicalize().context("open the Git repository path")
}

fn text_line(bytes: &[u8]) -> Result<&str> {
    let text = std::str::from_utf8(bytes).context("Git returned non-UTF-8 text")?;
    Ok(text.strip_suffix('\n').unwrap_or(text))
}

fn valid_commit(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn validate_name(name: &str) -> Result<()> {
    ensure!(
        name.len() <= 64
            && name
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "a worktree name starts with a letter or digit and uses at most 64 letters, digits, hyphens or underscores"
    );
    Ok(())
}
