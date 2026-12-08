mod format;
mod hunks;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;

use crate::workspace::{FileChange, Replacement, Version, Workspace};

use super::{FileOperation, MAX_PATCH_BYTES, MAX_PATCH_STRIP, edit};

const MAX_PATHS: usize = 64;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Patch<'a> {
    #[serde(borrow)]
    patch: std::borrow::Cow<'a, str>,
    strip: Option<usize>,
}

struct ParsedPatch<'a> {
    files: Vec<format::FilePatch<'a>>,
    paths: BTreeSet<PathBuf>,
}

pub(super) fn permission(workspace: &Workspace, arguments: &Value) -> Option<Rule> {
    let request = Patch::deserialize(arguments).ok()?;
    Some(request.parse().ok()?.permission(workspace))
}

impl Patch<'_> {
    fn parse(&self) -> Result<ParsedPatch<'_>> {
        ensure!(
            self.patch.len() <= MAX_PATCH_BYTES && !self.patch.contains('\0'),
            "patch requires text of at most {MAX_PATCH_BYTES} bytes"
        );
        ensure!(
            self.strip.is_none_or(|v| v <= MAX_PATCH_STRIP),
            "patch strip must be between 0 and {MAX_PATCH_STRIP}"
        );
        let files = format::parse(&self.patch, self.strip)?;
        let mut sources = BTreeSet::new();
        let mut destinations = BTreeSet::new();
        for file in &files {
            if let Some(path) = &file.from {
                ensure!(
                    sources.insert(path),
                    "repeated patch source {}",
                    path.display()
                );
            }
            if let Some(path) = &file.to {
                ensure!(
                    destinations.insert(path),
                    "repeated patch destination {}",
                    path.display()
                );
            }
        }
        let paths = sources
            .union(&destinations)
            .map(|&path| path.clone())
            .collect::<BTreeSet<_>>();
        ensure!(
            paths.len() <= MAX_PATHS,
            "a patch may touch at most {MAX_PATHS} paths"
        );
        Ok(ParsedPatch { files, paths })
    }

    pub(super) fn plan(&self, workspace: &Workspace) -> Result<(String, String, FileOperation)> {
        let patch = self.parse()?;
        ensure!(
            patch.permission(workspace) != Rule::Deny,
            "patch touches a path that is denied for editing"
        );
        edit::plan(patch.changes(workspace)?)
    }
}

impl ParsedPatch<'_> {
    fn permission(&self, workspace: &Workspace) -> Rule {
        self.paths.iter().fold(Rule::Allow, |permission, path| {
            if workspace.validate_path(path).is_err() {
                return Rule::Deny;
            }
            permission.intersect(workspace.path_edit(path))
        })
    }

    fn changes(self, workspace: &Workspace) -> Result<Vec<FileChange>> {
        let baselines = self
            .paths
            .into_iter()
            .map(|path| {
                let baseline = workspace
                    .read_version_if_present(&path)
                    .with_context(|| format!("read patch target {}", path.display()))?;
                Ok((path, baseline))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let sources: BTreeSet<_> = self
            .files
            .iter()
            .filter_map(|file| file.from.as_ref())
            .collect();
        let mut replacements = BTreeMap::new();
        for file in &self.files {
            let source = file
                .from
                .as_ref()
                .map(|path| {
                    baselines[path]
                        .as_ref()
                        .with_context(|| format!("patch source {} does not exist", path.display()))
                })
                .transpose()?;
            if let Some(destination) = &file.to {
                ensure!(
                    sources.contains(destination) || baselines[destination].is_none(),
                    "patch destination {} already exists",
                    destination.display()
                );
            }
            let path = file
                .to
                .as_ref()
                .or(file.from.as_ref())
                .expect("a parsed patch has a path");
            let replacement = apply_file(file, source)
                .with_context(|| format!("generate change to {}", path.display()))?;
            if let (Some(path), Some(replacement)) = (&file.to, replacement) {
                replacements.insert(path, replacement);
            }
        }

        let mut changes = baselines
            .into_iter()
            .map(|(path, baseline)| {
                let replacement = replacements.remove(&path);
                ensure!(
                    !baseline
                        .as_ref()
                        .zip(replacement.as_ref())
                        .is_some_and(|(file, replacement)| replacement.matches(file)),
                    "patch makes no change to {}",
                    path.display()
                );
                Ok(FileChange {
                    path,
                    baseline,
                    replacement,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        // A rename's new path must exist before its original path is removed.
        changes.sort_by_key(|change| change.replacement.is_none());
        Ok(changes)
    }
}

fn apply_file(
    file: &format::FilePatch<'_>,
    source: Option<&Version>,
) -> Result<Option<Replacement>> {
    let original = source
        .map(|version| std::str::from_utf8(&version.bytes))
        .transpose()?
        .unwrap_or_default();
    ensure!(
        !original.contains('\0'),
        "only UTF-8 text patches are supported"
    );
    let mut mode = source.map_or(0o600, |file| file.permissions() & 0o777);
    if let Some(executable) = file.old_exec {
        ensure!(
            executable == (mode & 0o111 != 0),
            "patch's old mode disagrees with the current file"
        );
    }
    let text = hunks::apply(original, &file.hunks)?;
    if file.to.is_none() {
        ensure!(
            text.is_empty(),
            "a removal must account for the complete file contents"
        );
        return Ok(None);
    }
    match file.new_exec {
        Some(true) if mode & 0o111 == 0 => mode |= 0o100,
        Some(false) => mode &= !0o111,
        _ => {}
    }
    Ok(Some(Replacement::text(text, mode)))
}

fn syntax(line: &str) -> &str {
    line.strip_suffix('\r').unwrap_or(line)
}
