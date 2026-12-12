pub mod checkpoints;
mod discovery;
pub(crate) mod folders;
mod git;
mod permissions;
pub(crate) mod review;
mod worktrees;

pub use discovery::SourceMatches;
pub use worktrees::{Worktree, WorktreeSession, Worktrees};

use std::{
    ffi::OsString,
    fs::File,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use crate::config::WorkspacePaths;
use alsvith_core::Rule;
use anyhow::{Context, Result, bail, ensure};
use globset::{Glob, GlobSet, GlobSetBuilder};
use sha2::{Digest, Sha256};

pub(crate) use permissions::normal_path;
use permissions::{Access, Permissions};

#[cfg(unix)]
use rustix::fs::{OFlags, openat};

pub const MAX_FILE_BYTES: usize = 256 * 1024;
pub const MAX_ENTRIES: usize = 4096;

#[derive(Clone)]
pub struct Workspace {
    root: PathBuf,
    root_fd: Arc<File>,
    excluded: GlobSet,
    respect_gitignore: bool,
    protected: Arc<Vec<PathBuf>>,
    permissions: Arc<Permissions>,
    admitted_project: Option<Option<String>>,
}

impl Workspace {
    pub fn open(path: &Path, excludes: &[String]) -> Result<Self> {
        let mut builder = GlobSetBuilder::new();
        for pattern in excludes {
            builder.add(
                Glob::new(pattern)
                    .with_context(|| format!("invalid workspace exclusion {pattern:?}"))?,
            );
        }
        Self::open_with_exclusions(path, builder.build()?)
    }

    fn open_with_exclusions(path: &Path, excluded: GlobSet) -> Result<Self> {
        let root = path
            .canonicalize()
            .with_context(|| format!("open workspace {}", path.display()))?;
        ensure!(
            root.parent().is_some(),
            "filesystem roots cannot be selected as workspaces"
        );
        ensure!(root.to_str().is_some(), "workspace path is not UTF-8");
        #[cfg(unix)]
        let root_fd = Arc::new(open_directory_path(&root)?);
        #[cfg(not(unix))]
        let root_fd = return Err(anyhow::anyhow!(
            "anchored workspace access is unavailable on this platform"
        ));
        Ok(Self {
            root,
            root_fd,
            excluded,
            respect_gitignore: true,
            protected: Arc::new(Vec::new()),
            permissions: Arc::new(Permissions::default()),
            admitted_project: None,
        })
    }

    pub(crate) fn in_worktree(&self, path: &Path) -> Result<Self> {
        let mut workspace = Self::open_with_exclusions(path, self.excluded.clone())?;
        ensure!(workspace.root == path, "the worktree directory changed");
        workspace.respect_gitignore = self.respect_gitignore;
        workspace.permissions.clone_from(&self.permissions);
        workspace.protected.clone_from(&self.protected);
        Ok(workspace)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn with_gitignore(mut self, respect_gitignore: bool) -> Self {
        self.respect_gitignore = respect_gitignore;
        self
    }

    pub fn set_permissions(&mut self, paths: &WorkspacePaths) -> Result<()> {
        self.permissions = Arc::new(Permissions::compile(paths)?);
        Ok(())
    }

    /// The text of a guide for coding agents at `path`, such as `AGENTS.md`, when it exists.
    ///
    /// Nothing here is required, so an unreadable file is left out instead of failing. A
    /// guide beyond `limit` bytes keeps its beginning and says where it was cut, and the model
    /// can read the remainder with its file tools.
    pub(crate) fn guide(&self, path: &Path, limit: usize) -> Option<String> {
        let file = self.read_version(path).ok()??;
        let text = String::from_utf8(file.bytes).ok()?;
        if text.trim().is_empty() {
            return None;
        }
        if text.len() <= limit {
            return Some(text);
        }
        let end = text.floor_char_boundary(limit);
        let end = text[..end].rfind('\n').map_or(end, |line| line + 1);
        (end > 0).then(|| {
            format!(
                "{}\n[{} continues. Only the first {end} of {} bytes are included here.]\n",
                &text[..end],
                path.display(),
                text.len()
            )
        })
    }

    pub(crate) fn path_read(&self, path: &Path) -> Rule {
        self.permissions.rule(path, Access::Read)
    }

    pub(crate) fn git_read(&self, path: &Path) -> Rule {
        if self.configured_exclusion(path) {
            Rule::Deny
        } else {
            self.path_read(path)
        }
    }

    pub(crate) fn path_edit(&self, path: &Path) -> Rule {
        if self.path_read(path) != Rule::Allow {
            // File edit preparation reads the baseline before the operator sees the diff.
            return Rule::Deny;
        }
        self.permissions.rule(path, Access::Edit)
    }

    pub(crate) fn require_automatic_read(&self, path: &Path) -> Result<()> {
        ensure!(
            self.path_read(path) == Rule::Allow,
            "workspace path {:?} is unavailable for automatic reading",
            path.display().to_string()
        );
        Ok(())
    }

    pub fn edit_supported(&self) -> bool {
        cfg!(target_os = "linux")
    }

    pub fn identity(&self) -> Result<String> {
        #[cfg(unix)]
        {
            let stat = rustix::fs::fstat(&self.root_fd)?;
            Ok(format!("{}:{}", stat.st_dev, stat.st_ino))
        }
        #[cfg(not(unix))]
        anyhow::bail!("workspace identity unavailable on this platform")
    }

    pub fn validate_scope(&self) -> Result<()> {
        ensure!(self.root_matches(), "selected workspace directory changed");
        if let Some(expected) = &self.admitted_project {
            let current = self.project_config()?.map(|version| version.fingerprint);
            ensure!(
                &current == expected,
                "admitted project settings changed. Restart or reload to review them again"
            );
        }
        Ok(())
    }

    pub(crate) fn project_revision(&self) -> Option<Option<&str>> {
        self.admitted_project.as_ref().map(Option::as_deref)
    }

    fn project_config(&self) -> Result<Option<Version>> {
        #[cfg(unix)]
        {
            let directory = match openat(
                &*self.root_fd,
                ".alsvith",
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
                rustix::fs::Mode::empty(),
            ) {
                Ok(fd) => File::from(fd),
                Err(rustix::io::Errno::NOENT) => return Ok(None),
                Err(error) => {
                    return Err(error).context("open admitted project configuration directory");
                }
            };
            read_at(&directory, &OsString::from("config.lua"))
        }
        #[cfg(not(unix))]
        anyhow::bail!("project configuration unavailable on this platform")
    }

    pub fn read(&self, path: &Path) -> Result<String> {
        self.require_automatic_read(path)?;
        self.read_selected(path)
    }

    pub(crate) fn read_selected(&self, path: &Path) -> Result<String> {
        let bytes = self.read_selected_bytes(path, MAX_FILE_BYTES)?;
        String::from_utf8(bytes).context("only UTF-8 text files are supported")
    }

    /// Reads a file the user chose, up to `limit` bytes, whatever its contents.
    pub(crate) fn read_selected_bytes(&self, path: &Path, limit: usize) -> Result<Vec<u8>> {
        ensure!(
            self.path_read(path) != Rule::Deny,
            "workspace path {:?} is denied for reading",
            path.display().to_string()
        );
        let stored = self
            .read_anchored_with_limit(path, limit)?
            .with_context(|| format!("{} does not exist", path.display()))?;
        Ok(stored.bytes)
    }

    pub fn read_version(&self, path: &Path) -> Result<Option<Version>> {
        self.require_automatic_read(path)?;
        self.read_anchored(path)
    }

    fn read_anchored(&self, path: &Path) -> Result<Option<Version>> {
        self.read_anchored_with_limit(path, MAX_FILE_BYTES)
    }

    fn read_anchored_with_limit(&self, path: &Path, limit: usize) -> Result<Option<Version>> {
        #[cfg(unix)]
        {
            let (directory, name) = self.parent(path)?;
            read_at_with_limit(&directory, &name, limit)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, limit);
            anyhow::bail!("anchored workspace access is unavailable on this platform")
        }
    }

    pub(crate) fn read_version_if_present(&self, path: &Path) -> Result<Option<Version>> {
        self.read_if_present_with_limit(path, MAX_FILE_BYTES)
    }

    fn read_if_present_with_limit(&self, path: &Path, limit: usize) -> Result<Option<Version>> {
        self.require_automatic_read(path)?;
        match self.read_anchored_with_limit(path, limit) {
            Err(error) if missing_path(&error) => Ok(None),
            result => result,
        }
    }

    pub(crate) fn remove_skill(&self, path: &Path, fingerprint: &str) -> Result<()> {
        ensure!(
            self.path_edit(path) != Rule::Deny,
            "skill path is denied for editing"
        );
        #[cfg(unix)]
        {
            let (directory, name) = self.parent(path)?;
            let current = read_at(&directory, &name)?.context("skill file disappeared")?;
            ensure!(
                current.fingerprint == fingerprint,
                "skill file changed before removal"
            );
            rustix::fs::unlinkat(&directory, name, rustix::fs::AtFlags::empty())
                .context("remove skill instruction file")?;
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = (path, fingerprint);
            anyhow::bail!("anchored workspace access is unavailable on this platform")
        }
    }

    pub fn git_head(&self) -> Result<String> {
        ensure!(
            self.git_read(Path::new(".git/HEAD")) != Rule::Deny,
            "Git HEAD is denied for reading"
        );
        #[cfg(unix)]
        {
            ensure!(self.root_matches(), "workspace directory changed");
            let (directory, linked) = self.git_directory()?;
            let head =
                read_at(&directory, &OsString::from("HEAD"))?.context("Git HEAD is missing")?;
            ensure!(head.bytes.len() <= 1024, "Git HEAD is invalid");
            let head = std::str::from_utf8(&head.bytes)?.trim();
            let valid_commit = |value: &str| {
                matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
            };
            if valid_commit(head) {
                return Ok(format!("Detached HEAD at {head}"));
            }
            let reference = head.strip_prefix("ref: ").context("unsupported Git HEAD")?;
            ensure!(
                reference.starts_with("refs/")
                    && reference
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "/_.-".contains(c))
                    && Path::new(reference)
                        .components()
                        .all(|part| matches!(part, Component::Normal(_))),
                "invalid Git reference"
            );
            if linked || self.git_read(&Path::new(".git").join(reference)) != Rule::Allow {
                return Ok(format!("HEAD points to {reference}"));
            }
            let mut parent = directory;
            for part in Path::new(reference)
                .parent()
                .context("invalid Git reference")?
                .components()
            {
                let Ok(next) = open_child_directory(&parent, Path::new(part.as_os_str())) else {
                    return Ok(format!("HEAD points to {reference}"));
                };
                parent = next;
            }
            let name = Path::new(reference)
                .file_name()
                .context("invalid Git reference")?
                .to_owned();
            if let Some(version) = read_at(&parent, &name)?
                && let Ok(text) = std::str::from_utf8(&version.bytes)
                && valid_commit(text.trim())
            {
                return Ok(format!("HEAD points to {reference} at {}", text.trim()));
            }
            Ok(format!("HEAD points to {reference}"))
        }
        #[cfg(not(unix))]
        anyhow::bail!("Git inspection is unavailable on this platform")
    }

    #[cfg(unix)]
    fn git_directory(&self) -> Result<(File, bool)> {
        let marker = Path::new(".git");
        if let Ok(directory) = open_child_directory(&self.root_fd, marker) {
            return Ok((directory, false));
        }
        let pointer = read_at_with_limit(&self.root_fd, &OsString::from(marker), 4096)?
            .context("workspace has no supported .git directory or worktree file")?;
        let locator = std::str::from_utf8(&pointer.bytes)?
            .trim_end_matches(['\r', '\n'])
            .strip_prefix("gitdir: ")
            .filter(|path| !path.is_empty())
            .context("invalid Git worktree pointer")?;
        let metadata = self
            .root
            .join(locator)
            .canonicalize()
            .context("open Git worktree metadata")?;
        ensure!(
            metadata.parent().and_then(Path::file_name) == Some(std::ffi::OsStr::new("worktrees")),
            "workspace is not a linked Git worktree"
        );
        let directory = open_directory_path(&metadata)?;
        let backlink = read_at_with_limit(&directory, &OsString::from("gitdir"), 4096)?
            .context("Git worktree backlink is missing")?;
        let backlink = std::str::from_utf8(&backlink.bytes)?.trim_end_matches(['\r', '\n']);
        ensure!(
            metadata.join(backlink).canonicalize()? == self.root.join(marker),
            "Git worktree metadata belongs to another checkout"
        );
        Ok((directory, true))
    }

    pub fn root_matches(&self) -> bool {
        #[cfg(unix)]
        {
            open_directory_path(&self.root)
                .ok()
                .and_then(|file| same_directory(&file, &self.root_fd).ok())
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        false
    }

    pub(crate) fn validate_path(&self, path: &Path) -> Result<()> {
        // Tools take paths relative to the workspace. Name the one the model meant.
        if let Ok(relative) = path.strip_prefix(&self.root)
            && path.is_absolute()
            && !relative.as_os_str().is_empty()
        {
            bail!(
                "use the workspace-relative path {:?} instead of the absolute one",
                relative.display().to_string()
            );
        }
        let normal = normal_path(path)
            .context("path must be in the workspace and within the file policy")?;
        ensure!(
            !normal.as_os_str().is_empty() && !self.excluded_normal(&normal),
            "path must be in the workspace and within the file policy"
        );
        ensure!(
            self.root_matches(),
            "the selected workspace directory changed"
        );
        Ok(())
    }

    pub(crate) fn excluded(&self, path: &Path) -> bool {
        normal_path(path).is_none_or(|normal| self.excluded_normal(&normal))
    }

    fn excluded_normal(&self, path: &Path) -> bool {
        // Skills and prompt files in `.alsvith` are project content like any other.
        let guarded = [".alsvith/skills", ".alsvith/commands"]
            .iter()
            .find_map(|prefix| path.strip_prefix(prefix).ok())
            .unwrap_or(path);
        self.configured_exclusion(path)
            || self.protected.iter().any(|prefix| path.starts_with(prefix))
            || guarded.components().any(|component| {
                let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
                matches!(
                    name.as_str(),
                    ".git"
                        | ".alsvith"
                        | ".ssh"
                        | ".aws"
                        | ".gnupg"
                        | ".config"
                        | ".netrc"
                        | ".npmrc"
                        | ".pypirc"
                        | ".docker"
                        | ".kube"
                        | "node_modules"
                        | "target"
                        | ".venv"
                        | ".git-credentials"
                ) || name.starts_with(".env")
                    || name.starts_with(".alsvith-")
                    || name.ends_with(".pem")
                    || name.ends_with(".key")
                    || name.ends_with(".p12")
            })
    }

    fn protect_local_path(&mut self, path: &Path) -> Result<()> {
        if let Ok(relative) = path.strip_prefix(&self.root) {
            ensure!(
                !relative.as_os_str().is_empty(),
                "use a data directory separate from the workspace root"
            );
            Arc::make_mut(&mut self.protected).push(relative.to_owned());
        }
        Ok(())
    }

    fn configured_exclusion(&self, path: &Path) -> bool {
        !self.excluded.is_empty()
            && path
                .ancestors()
                .any(|part| !part.as_os_str().is_empty() && self.excluded.is_match(part))
    }

    #[cfg(unix)]
    fn directory(&self, path: &Path) -> Result<File> {
        let mut parts = path.components();
        let first = parts
            .next()
            .map_or(Path::new("."), |part| Path::new(part.as_os_str()));
        // Open a fresh file description so an edit lock cannot outlive this handle.
        let mut dir = open_child_directory(&self.root_fd, first)?;
        for component in parts {
            dir = open_child_directory(&dir, Path::new(component.as_os_str()))?;
        }
        Ok(dir)
    }

    /// Create the folders a new file needs, one level at a time and without following links.
    #[cfg(unix)]
    pub(crate) fn create_parents(&self, path: &Path) -> Result<()> {
        self.validate_path(path)?;
        let parent = path.parent().context("path has no parent")?;
        let mut directory = open_child_directory(&self.root_fd, Path::new("."))?;
        for component in parent.components() {
            let name = Path::new(component.as_os_str());
            directory = match open_child_directory(&directory, name) {
                Ok(child) => child,
                Err(error) if missing_path(&error) => {
                    match rustix::fs::mkdirat(
                        &directory,
                        name,
                        rustix::fs::Mode::from_bits_truncate(0o777),
                    ) {
                        Ok(()) | Err(rustix::io::Errno::EXIST) => {}
                        Err(error) => {
                            return Err(error)
                                .with_context(|| format!("create folder for {}", path.display()));
                        }
                    }
                    open_child_directory(&directory, name)?
                }
                Err(error) => return Err(error),
            };
        }
        Ok(())
    }

    #[cfg(unix)]
    fn parent(&self, path: &Path) -> Result<(File, OsString)> {
        self.validate_path(path)?;
        let parent = path.parent().context("path has no parent")?;
        let dir = self.directory(parent)?;
        Ok((
            dir,
            path.file_name().context("path has no name")?.to_owned(),
        ))
    }
}

pub(crate) fn validate_path_permissions(paths: &WorkspacePaths) -> Result<()> {
    ensure!(
        paths.layers().iter().map(Vec::len).sum::<usize>() <= 256,
        "a policy accepts at most 256 workspace path rules"
    );
    Permissions::compile(paths)?;
    Ok(())
}

fn missing_path(error: &anyhow::Error) -> bool {
    #[cfg(unix)]
    if error.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) {
        return true;
    }
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
}

#[derive(Debug)]
pub struct Version {
    pub bytes: Vec<u8>,
    pub fingerprint: String,
    pub(crate) sha256: String,
    #[cfg(target_os = "linux")]
    pub mode: u32,
}

impl Version {
    pub(crate) fn permissions(&self) -> u32 {
        #[cfg(target_os = "linux")]
        {
            self.mode & 0o7777
        }
        #[cfg(not(target_os = "linux"))]
        {
            0o600
        }
    }
}

#[cfg(unix)]
fn open_directory_path(path: &Path) -> Result<File> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        rustix::fs::Mode::empty(),
    )?
    .into())
}

#[cfg(unix)]
fn open_child_directory(directory: &File, path: &Path) -> Result<File> {
    Ok(openat(
        directory,
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        rustix::fs::Mode::empty(),
    )?
    .into())
}

#[cfg(unix)]
fn same_directory(first: &File, second: &File) -> Result<bool> {
    let first = rustix::fs::fstat(first)?;
    let second = rustix::fs::fstat(second)?;
    Ok(first.st_dev == second.st_dev && first.st_ino == second.st_ino)
}

#[cfg(unix)]
fn read_at(directory: &File, name: &OsString) -> Result<Option<Version>> {
    read_at_with_limit(directory, name, MAX_FILE_BYTES)
}

#[cfg(unix)]
fn read_at_with_limit(directory: &File, name: &OsString, limit: usize) -> Result<Option<Version>> {
    let handle = match openat(
        directory,
        name,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        rustix::fs::Mode::empty(),
    ) {
        Ok(handle) => handle,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("open {:?}", name)),
    };
    let file = File::from(handle);
    let stat = rustix::fs::fstat(&file)?;
    ensure!(
        rustix::fs::FileType::from_raw_mode(stat.st_mode) == rustix::fs::FileType::RegularFile
            && stat.st_nlink == 1,
        "only regular files without additional hard links are supported"
    );
    ensure!(stat.st_size <= limit as _, "file exceeds {limit} bytes");
    let mut bytes = Vec::new();
    (&file).take((limit + 1) as u64).read_to_end(&mut bytes)?;
    let after = rustix::fs::fstat(file)?;
    ensure!(
        bytes.len() <= limit
            && stat.st_size == after.st_size
            && stat.st_mode == after.st_mode
            && stat.st_nlink == after.st_nlink
            && stat.st_mtime == after.st_mtime
            && stat.st_mtime_nsec == after.st_mtime_nsec,
        "file changed during read or exceeds the size limit"
    );
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    let fingerprint = format!("{}:{}:{sha256}", stat.st_dev, stat.st_ino);
    Ok(Some(Version {
        bytes,
        fingerprint,
        sha256,
        #[cfg(target_os = "linux")]
        mode: stat.st_mode,
    }))
}

mod edit;
mod restore;
pub(crate) use edit::{EditBatch, FileChange, Replacement};
pub use restore::{EditRestore, RestorePreview, RestoreReceipt, RestoreTarget, prepare_restore};

fn operator_policy(
    config: &crate::config::LoadedConfig,
    options: &crate::engine::Options,
    preset: Option<&crate::store::SessionPreset>,
) -> Result<crate::config::Policy> {
    let preset = preset.filter(|preset| {
        options
            .profile
            .as_ref()
            .is_none_or(|profile| profile == &preset.profile)
    });
    let (_, profile) = config.profile(
        options
            .profile
            .as_deref()
            .or(preset.map(|preset| preset.profile.as_str())),
    )?;
    let (profile, _) = config.settings.resolve_agent(
        profile,
        options
            .agent
            .as_deref()
            .or(preset.and_then(|preset| preset.agent.as_deref())),
    )?;
    let (_, policy) = config.policy(
        &profile,
        options
            .policy
            .as_deref()
            .or(preset.and_then(|preset| preset.policy.as_deref())),
    )?;
    Ok(policy)
}

pub fn configure_workspace(
    path: &Path,
    excludes: &[String],
    admit: bool,
) -> Result<(Workspace, Vec<String>, Option<String>)> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Project {
        #[serde(default)]
        workspace: ProjectWorkspace,
        defaults: Option<crate::config::Defaults>,
    }
    #[derive(Default, serde::Deserialize)]
    #[serde(default, deny_unknown_fields)]
    struct ProjectWorkspace {
        exclude: Vec<String>,
        instructions: Vec<String>,
    }
    if !admit {
        return Ok((Workspace::open(path, excludes)?, Vec::new(), None));
    }
    let original = Workspace::open(path, excludes)?;
    let mut merged_excludes = excludes.to_vec();
    let mut instructions = Vec::new();
    let mut suggestion = None;
    let candidate = original.project_config()?;
    let revision = candidate.as_ref().map(|file| file.fingerprint.clone());
    if let Some(file) = candidate {
        ensure!(
            file.bytes.len() <= 64 * 1024,
            "project configuration exceeds its size limit"
        );
        let text = String::from_utf8(file.bytes)?;
        let project: Project = crate::config::read_lua(&text, "admitted project configuration")?;
        merged_excludes.extend(project.workspace.exclude);
        instructions = project.workspace.instructions;
        suggestion = project.defaults.map(|value| value.profile);
    }
    let mut workspace = Workspace::open(path, &merged_excludes)?;
    ensure!(
        workspace.identity()? == original.identity()?,
        "workspace changed while admitting project settings"
    );
    workspace.admitted_project = Some(revision);
    workspace.validate_scope()?;
    Ok((workspace, instructions, suggestion))
}
