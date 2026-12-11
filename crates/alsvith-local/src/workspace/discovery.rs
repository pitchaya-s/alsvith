#[cfg(unix)]
mod gitignore;
#[cfg(all(test, unix))]
mod tests;

use std::{
    collections::BinaryHeap,
    path::{Path, PathBuf},
};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use tokio_util::sync::CancellationToken;

#[cfg(unix)]
use rustix::fs::{AtFlags, FileType};

#[cfg(unix)]
use super::open_child_directory;
use super::{MAX_ENTRIES, Workspace};
use crate::matching::score_lowercase_query;
#[cfg(unix)]
use gitignore::IgnoreRules;

const MAX_DEPTH: usize = 18;
const SOURCE_RESULTS: usize = 200;

#[derive(Clone, Copy)]
enum ScanMode {
    Discovery,
    Projection,
    Checkpoint,
}

#[derive(Default)]
pub struct SourceMatches {
    pub paths: Vec<PathBuf>,
    pub scan_limited: bool,
}

impl Workspace {
    pub(crate) fn child_directories(&self, path: &Path, limit: usize) -> Result<Vec<String>> {
        self.children(path, limit, true)
    }

    /// The names of the regular files directly inside `path`, without following links.
    pub(crate) fn child_files(&self, path: &Path, limit: usize) -> Result<Vec<String>> {
        self.children(path, limit, false)
    }

    fn children(&self, path: &Path, limit: usize, directories: bool) -> Result<Vec<String>> {
        #[cfg(unix)]
        {
            let kind = if directories {
                FileType::Directory
            } else {
                FileType::RegularFile
            };
            let directory = if path.as_os_str().is_empty() {
                self.validate_scope()?;
                open_child_directory(&self.root_fd, Path::new("."))?
            } else {
                if self.excluded(path) {
                    return Ok(Vec::new());
                }
                self.validate_path(path)?;
                self.directory(path)?
            };
            let mut names = Vec::new();
            for (index, entry) in rustix::fs::Dir::read_from(&directory)?.enumerate() {
                ensure!(index < limit + 2, "directory exceeds {limit} entries");
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    continue;
                };
                if matches!(name, "." | "..") {
                    continue;
                }
                let Ok(stat) = rustix::fs::statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)
                else {
                    continue;
                };
                if FileType::from_raw_mode(stat.st_mode) == kind {
                    names.push(name.to_owned());
                }
            }
            Ok(names)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, limit, directories);
            anyhow::bail!("anchored workspace access is unavailable on this platform")
        }
    }

    pub fn list(&self, path: &Path) -> Result<Vec<PathBuf>> {
        Ok(self
            .collect_files(path, ScanMode::Projection, &CancellationToken::new())?
            .0)
    }

    /// Discover readable files and report whether the entry limit ended the scan early.
    pub(crate) fn scan(
        &self,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(Vec<PathBuf>, bool)> {
        self.collect_files(path, ScanMode::Discovery, cancel)
    }

    fn collect_files(
        &self,
        path: &Path,
        mode: ScanMode,
        cancel: &CancellationToken,
    ) -> Result<(Vec<PathBuf>, bool)> {
        let mut paths = Vec::new();
        let limited = self.visit_files(path, MAX_ENTRIES, cancel, mode, |path| paths.push(path))?;
        paths.sort();
        Ok((paths, limited))
    }

    pub fn find_sources(
        &self,
        query: &str,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<SourceMatches> {
        let query = query.trim().to_lowercase();
        let mut best = BinaryHeap::with_capacity(SOURCE_RESULTS);
        let scan_limited =
            self.visit_files(Path::new(""), limit, cancel, ScanMode::Discovery, |path| {
                let Some(name) = path.to_str() else { return };
                let exact_filename = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.eq_ignore_ascii_case(&query));
                let score = if exact_filename || query.is_empty() {
                    Some(0)
                } else {
                    score_lowercase_query(name, &query).map(|score| score + 1)
                };
                if let Some(score) = score {
                    let candidate = (score, path);
                    if best.len() < SOURCE_RESULTS {
                        best.push(candidate);
                    } else if let Some(mut last) = best.peek_mut()
                        && candidate < *last
                    {
                        *last = candidate;
                    }
                }
            })?;
        Ok(SourceMatches {
            paths: best
                .into_sorted_vec()
                .into_iter()
                .map(|(_, path)| path)
                .collect(),
            scan_limited,
        })
    }

    pub(super) fn checkpoint_paths(
        &self,
        limit: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        let limited =
            self.visit_files(Path::new(""), limit, cancel, ScanMode::Checkpoint, |path| {
                files.push(path);
            })?;
        ensure!(
            !limited,
            "workspace checkpoint scan exceeded workspace.source_scan_limit"
        );
        files.sort();
        Ok(files)
    }

    // Queue directory paths rather than open handles, which keeps descriptor use
    // bounded even when one directory has thousands of children.
    fn visit_files(
        &self,
        path: &Path,
        limit: usize,
        cancel: &CancellationToken,
        mode: ScanMode,
        mut visit: impl FnMut(PathBuf),
    ) -> Result<bool> {
        #[cfg(unix)]
        {
            use std::path::Component;

            let strict = matches!(mode, ScanMode::Checkpoint);
            let respect_gitignore = self.respect_gitignore && matches!(mode, ScanMode::Discovery);
            if path.as_os_str().is_empty() {
                ensure!(
                    self.root_matches(),
                    "the selected workspace directory changed"
                );
            } else {
                self.validate_path(path)?;
            }
            let mut ignores = IgnoreRules::default();
            let mut first = open_child_directory(&self.root_fd, Path::new("."))?;
            let mut start = PathBuf::new();
            for part in path.components() {
                let Component::Normal(name) = part else {
                    continue;
                };
                ensure!(!cancel.is_cancelled(), "workspace source search cancelled");
                if respect_gitignore {
                    ignores.enter(self, &first, &start);
                }
                start.push(name);
                if ignores.is_ignored(&start, true) {
                    return Ok(false);
                }
                first = open_child_directory(&first, Path::new(name))?;
            }
            let mut pending = Vec::new();
            let mut current = Some((first, start, 0));
            let mut remaining = limit;
            while let Some((directory, path, depth)) = current.take() {
                ensure!(!cancel.is_cancelled(), "workspace source search cancelled");
                if respect_gitignore {
                    ignores.enter(self, &directory, &path);
                }
                let mut entries = rustix::fs::Dir::read_from(&directory)?;
                for entry in &mut entries {
                    ensure!(!cancel.is_cancelled(), "workspace source search cancelled");
                    if remaining == 0 {
                        return Ok(true);
                    }
                    remaining -= 1;
                    let entry = entry?;
                    let Ok(name) = entry.file_name().to_str() else {
                        continue;
                    };
                    if matches!(name, "." | "..")
                        || name.chars().any(crate::tools::unsafe_display_character)
                    {
                        continue;
                    }
                    let next = path.join(name);
                    if next.as_os_str().len() > 1024 || self.excluded(&next) {
                        continue;
                    }
                    let stat = match rustix::fs::statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW)
                    {
                        Ok(stat) => stat,
                        Err(error) if strict => {
                            return Err(error).with_context(|| {
                                format!("inspect checkpoint path {}", next.display())
                            });
                        }
                        Err(_) => continue,
                    };
                    match FileType::from_raw_mode(stat.st_mode) {
                        FileType::Directory
                            if (strict || depth < MAX_DEPTH)
                                && !ignores.is_ignored(&next, true) =>
                        {
                            pending.push((next, depth + 1))
                        }
                        FileType::RegularFile
                            if stat.st_nlink == 1
                                && self.path_read(&next) == Rule::Allow
                                && !ignores.is_ignored(&next, false) =>
                        {
                            visit(next)
                        }
                        _ => {}
                    }
                }
                while let Some((path, depth)) = pending.pop() {
                    match self.directory(&path) {
                        Ok(directory) => {
                            current = Some((directory, path, depth));
                            break;
                        }
                        Err(error) if strict => return Err(error),
                        Err(_) => {}
                    }
                }
            }
            Ok(false)
        }
        #[cfg(not(unix))]
        {
            let _ = (path, limit, cancel, mode, visit);
            anyhow::bail!("anchored workspace access is unavailable on this platform")
        }
    }
}
