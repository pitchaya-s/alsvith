mod file;
mod policy;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use super::{Discovery, Document, Library, Origin, Overrides, Selector, Summary};
use crate::{config::validate_id, workspace::Workspace};

use file::{Directory, SkillFile, unavailable};

use crate::config::expand_home;
use policy::Selection;

pub struct Matches {
    pub documents: Vec<Document>,
    pub warnings: Vec<String>,
}

pub struct Catalog {
    pub entries: Vec<Summary>,
    pub groups: Vec<Group>,
}

#[derive(Serialize)]
pub struct Group {
    pub name: String,
    pub active: usize,
    pub matched: usize,
}

impl Group {
    pub fn label(&self) -> String {
        if self.matched == 0 {
            "No skills found".into()
        } else if self.active == 0 {
            format!("Off · {} skills", self.matched)
        } else {
            format!("On · {}/{} skills", self.active, self.matched)
        }
    }
}

pub struct Removal(Vec<Located>);

impl Removal {
    pub fn warnings(&self) -> Vec<String> {
        duplicate_warnings(self.0.iter().map(|skill| &skill.document.summary))
    }

    pub fn execute(self) -> impl Iterator<Item = (PathBuf, Result<()>)> {
        self.0.into_iter().map(|skill| {
            let source = skill.document.summary.source;
            let result = skill
                .fingerprint
                .context("could not read the skill file before removal")
                .and_then(|fingerprint| skill.file.remove(&fingerprint));
            (source, result)
        })
    }
}

pub fn duplicate_warnings<'a>(summaries: impl IntoIterator<Item = &'a Summary>) -> Vec<String> {
    let mut groups = BTreeMap::<&str, Vec<String>>::new();
    for summary in summaries {
        groups
            .entry(&summary.name)
            .or_default()
            .push(summary.source.display().to_string());
    }
    groups
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(name, paths)| format!("Duplicate skill {name:?} · {}", paths.join(" · ")))
        .collect()
}

impl Library {
    pub(in crate::config) fn with_discovery(
        mut self,
        settings: Discovery,
        workspace: Option<Workspace>,
        workspace_reads: bool,
        overrides: Overrides,
    ) -> Self {
        self.settings = settings;
        self.workspace = workspace.map(Arc::new);
        self.workspace_reads = workspace_reads;
        self.overrides = overrides;
        self
    }

    pub(in crate::config) fn with_plugins(mut self, directories: Vec<PathBuf>) -> Self {
        self.plugins = directories;
        self
    }

    pub fn list(&self, all: bool) -> Result<Vec<Summary>> {
        Ok(self
            .catalog()?
            .entries
            .into_iter()
            .filter(|skill| all || skill.enabled)
            .collect())
    }

    pub fn catalog(&self) -> Result<Catalog> {
        let rules = Selection::load(self)?;
        let mut scanned = self.scan(None, &rules)?;
        let groups = rules
            .groups
            .iter()
            .map(|(name, members)| {
                let mut group = Group {
                    name: name.clone(),
                    active: 0,
                    matched: 0,
                };
                for skill in &scanned {
                    let summary = &skill.document.summary;
                    if members.matches(&summary.name, &summary.source) {
                        group.matched += 1;
                        group.active += usize::from(summary.enabled);
                    }
                }
                group
            })
            .collect();
        mark_duplicates(&mut scanned);
        let entries = scanned
            .into_iter()
            .map(|entry| entry.document.summary)
            .collect();
        Ok(Catalog { entries, groups })
    }

    pub fn read(&self, selector: &str) -> Result<Matches> {
        let documents: Vec<_> = self
            .lookup(selector)?
            .into_iter()
            .map(|entry| entry.document)
            .collect();
        let warnings = duplicate_warnings(documents.iter().map(|document| &document.summary));
        Ok(Matches {
            documents,
            warnings,
        })
    }

    pub fn plan_removal(&self, selector: &str) -> Result<Removal> {
        let matches = self.lookup(selector)?;
        if let Some(skill) = matches
            .iter()
            .find(|skill| matches!(skill.document.summary.origin, Origin::Plugin))
        {
            anyhow::bail!(
                "{} belongs to a plugin. Disable or remove the plugin instead",
                skill.document.summary.source.display()
            );
        }
        if let Some(skill) = matches.iter().find(|skill| skill.fingerprint.is_none()) {
            anyhow::bail!(
                "cannot prepare removal of {} · {}",
                skill.document.summary.source.display(),
                skill
                    .document
                    .summary
                    .issue
                    .as_deref()
                    .unwrap_or("file unavailable")
            );
        }
        if let Some(skill) = matches
            .iter()
            .find(|skill| skill.document.summary.issue.is_some() && !skill.file.is_discovered())
        {
            anyhow::bail!(
                "{} is not a valid skill file",
                skill.file.source().display()
            );
        }
        Ok(Removal(matches))
    }

    fn lookup(&self, selector: &str) -> Result<Vec<Located>> {
        let selector_kind = Selector::parse(selector)?;
        let rules = Selection::load(self)?;
        if let Selector::Group(name) = selector_kind {
            ensure!(
                rules.groups.contains_key(name),
                "unknown skill group @{name}"
            );
        }
        let mut matches: Vec<_> = self
            .scan(Some(selector_kind), &rules)?
            .into_iter()
            .filter(|skill| skill.document.summary.enabled)
            .collect();
        mark_duplicates(&mut matches);
        ensure!(
            !matches.is_empty(),
            "skill {selector:?} is unavailable in this profile"
        );
        Ok(matches)
    }

    fn scan(&self, selector: Option<Selector<'_>>, rules: &Selection) -> Result<Vec<Located>> {
        if let Some(workspace) = self.workspace.as_ref().filter(|_| self.workspace_reads) {
            workspace.validate_scope()?;
        }
        let mut seen = BTreeSet::new();
        let mut matches = Vec::new();
        for file in self.candidates(selector, rules)? {
            let Some(file) = self.admitted(file) else {
                continue;
            };
            let source = file.source();
            if !seen.insert(source) {
                continue;
            }
            let Some(mut item) = file.read() else {
                continue;
            };
            let summary = &mut item.document.summary;
            if !rules.selected(selector, summary) {
                continue;
            }
            summary.enabled = rules.allows(&summary.name, &summary.source);
            matches.push(item);
        }
        matches.sort_by(|left, right| left.document.summary.name.cmp(&right.document.summary.name));
        Ok(matches)
    }

    fn candidates(
        &self,
        selector: Option<Selector<'_>>,
        rules: &Selection,
    ) -> Result<Vec<SkillFile>> {
        if let Some(Selector::Path(path)) = selector {
            return Ok(self
                .explicit(&self.source_path(path)?)?
                .into_iter()
                .collect());
        }
        let mut files = Vec::new();
        for directory in self.directories()? {
            let names = match selector {
                Some(Selector::Name(name)) => vec![name.to_owned()],
                _ => directory.names()?,
            };
            files.extend(
                names
                    .into_iter()
                    .filter(|name| validate_id(name).is_ok())
                    .map(|name| directory.skill(&name)),
            );
        }
        for path in &rules.registered.paths {
            files.extend(self.explicit(path)?);
        }
        Ok(files)
    }

    fn directories(&self) -> Result<Vec<Directory>> {
        let installed = self.config_root.join("skills");
        let mut directories = Vec::new();
        if installed.try_exists()? {
            let path = super::constrained_path(&self.config_root, Path::new("skills"))?;
            directories.push(Directory::open(&path, Origin::Installed)?);
        }
        for path in &self.settings.paths.user {
            let Some(path) = expand_home(path) else {
                continue;
            };
            let path = self.config_root.join(path);
            if path.try_exists()? {
                let directory = Directory::open(&path, Origin::User)?;
                if !directories
                    .iter()
                    .any(|prior| prior.root() == directory.root())
                {
                    directories.push(directory);
                }
            }
        }
        for path in &self.plugins {
            directories.push(Directory::open(path, Origin::Plugin)?);
        }
        if let Some(workspace) = self.workspace.as_ref().filter(|_| self.workspace_reads) {
            directories.extend(
                self.settings
                    .paths
                    .workspace
                    .iter()
                    .map(|path| Directory::project(workspace.clone(), path.components().collect())),
            );
        }
        Ok(directories)
    }

    fn source_path(&self, path: &Path) -> Result<PathBuf> {
        let path = expand_home(path).context("home directory is unavailable")?;
        let mut absolute = if path.is_absolute() {
            path
        } else {
            match &self.workspace {
                Some(workspace) => workspace.root().join(path),
                None => std::env::current_dir()?.join(path),
            }
        };
        if absolute.extension().is_none_or(|ext| ext != "md") {
            absolute.push(super::INSTRUCTION_FILE);
        }
        let absolute: PathBuf = absolute.components().collect();
        if self
            .workspace
            .as_ref()
            .is_some_and(|ws| absolute.starts_with(ws.root()))
        {
            // Keep workspace paths lexical so the anchored reader rejects symlinks.
            return Ok(absolute);
        }
        let Some(parent) = absolute.parent() else {
            return Ok(absolute);
        };
        let Ok(parent) = parent.canonicalize() else {
            return Ok(absolute);
        };
        Ok(parent.join(absolute.file_name().context("missing skill file name")?))
    }

    fn explicit(&self, path: &Path) -> Result<Option<SkillFile>> {
        if let Some(workspace) = &self.workspace
            && let Ok(relative) = path.strip_prefix(workspace.root())
        {
            return Ok(Some(SkillFile::explicit(
                workspace.clone(),
                relative.to_owned(),
            )));
        }
        let parent = path
            .parent()
            .context("skill file has no parent directory")?;
        let relative = path.file_name().context("missing skill file name")?;
        match Workspace::open(parent, &[]) {
            Ok(directory) => Ok(Some(SkillFile::explicit(
                Arc::new(directory),
                relative.into(),
            ))),
            Err(error) if unavailable(&error) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn admitted(&self, file: SkillFile) -> Option<SkillFile> {
        let Some(workspace) = &self.workspace else {
            return Some(file);
        };
        let source = file.source();
        let Ok(relative) = source.strip_prefix(workspace.root()) else {
            return Some(file);
        };
        if !self.workspace_reads
            || workspace.excluded(relative)
            || workspace.path_read(relative) != alsvith_core::Rule::Allow
        {
            return None;
        }
        Some(file.anchored(workspace.clone(), relative.to_owned()))
    }
}

struct Located {
    file: SkillFile,
    document: Document,
    fingerprint: Option<String>,
}

fn mark_duplicates(entries: &mut [Located]) {
    for group in entries
        .chunk_by_mut(|left, right| left.document.summary.name == right.document.summary.name)
    {
        if group.len() > 1 {
            let count = group.len();
            for item in group {
                item.document.summary.matches = Some(count);
            }
        }
    }
}
