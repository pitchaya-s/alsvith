use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};

use super::{Located, Workspace};
use crate::config::skills::{
    Document, INSTRUCTION_FILE, MAX_ENTRIES, MAX_FILE_BYTES, Origin, Summary, parse,
};

pub(super) struct Directory {
    anchor: Arc<Workspace>,
    relative: PathBuf,
    origin: Origin,
}

impl Directory {
    pub(super) fn open(path: &Path, origin: Origin) -> Result<Self> {
        Ok(Self {
            anchor: Arc::new(Workspace::open(path, &[])?),
            relative: PathBuf::new(),
            origin,
        })
    }

    pub(super) fn project(anchor: Arc<Workspace>, relative: PathBuf) -> Self {
        Self {
            anchor,
            relative,
            origin: Origin::Workspace,
        }
    }

    pub(super) fn root(&self) -> &Path {
        self.anchor.root()
    }

    pub(super) fn names(&self) -> Result<Vec<String>> {
        match self.anchor.child_directories(&self.relative, MAX_ENTRIES) {
            Ok(names) => Ok(names),
            Err(error) if unavailable(&error) => Ok(Vec::new()),
            Err(error) => Err(error).with_context(|| {
                format!(
                    "read skill directory {}",
                    self.root().join(&self.relative).display()
                )
            }),
        }
    }

    pub(super) fn skill(&self, name: &str) -> SkillFile {
        SkillFile {
            anchor: self.anchor.clone(),
            relative: self.relative.join(name).join(INSTRUCTION_FILE),
            origin: self.origin,
            name: Some(name.into()),
        }
    }
}

pub(super) struct SkillFile {
    anchor: Arc<Workspace>,
    relative: PathBuf,
    origin: Origin,
    name: Option<String>,
}

impl SkillFile {
    pub(super) fn explicit(anchor: Arc<Workspace>, relative: PathBuf) -> Self {
        Self {
            anchor,
            relative,
            origin: Origin::Explicit,
            name: None,
        }
    }

    pub(super) fn anchored(mut self, anchor: Arc<Workspace>, relative: PathBuf) -> Self {
        self.anchor = anchor;
        self.relative = relative;
        if matches!(self.origin, Origin::Explicit) {
            self.origin = Origin::Workspace;
        }
        self
    }

    pub(super) fn source(&self) -> PathBuf {
        self.anchor.root().join(&self.relative)
    }

    pub(super) fn is_discovered(&self) -> bool {
        self.name.is_some()
    }

    pub(super) fn read(self) -> Option<Located> {
        if self.anchor.excluded(&self.relative) {
            return None;
        }
        let (document, fingerprint) = match self.anchor.read_version(&self.relative) {
            Ok(None) => return None,
            Ok(Some(record)) => (
                self.parse(record.bytes)
                    .unwrap_or_else(|error| self.diagnostic(error)),
                Some(record.fingerprint),
            ),
            Err(error) if unavailable(&error) => return None,
            Err(error) => (self.diagnostic(error), None),
        };
        Some(Located {
            file: self,
            document,
            fingerprint,
        })
    }

    fn parse(&self, bytes: Vec<u8>) -> Result<Document> {
        ensure!(
            bytes.len() <= MAX_FILE_BYTES,
            "skill instructions exceed {MAX_FILE_BYTES} bytes"
        );
        let content = String::from_utf8(bytes).context("skill instructions must be UTF-8")?;
        let document = parse(&content, self.source(), self.origin)?;
        ensure!(
            self.name
                .as_ref()
                .is_none_or(|name| *name == document.summary.name),
            "skill name must match its directory"
        );
        Ok(document)
    }

    fn diagnostic(&self, error: anyhow::Error) -> Document {
        Document {
            summary: Summary {
                name: self
                    .name
                    .clone()
                    .or_else(|| self.relative.file_stem()?.to_str().map(str::to_owned))
                    .unwrap_or_else(|| INSTRUCTION_FILE.into()),
                description: String::new(),
                source: self.source(),
                origin: self.origin,
                enabled: true,
                matches: None,
                issue: Some(format!("{error:#}")),
            },
            body: String::new(),
        }
    }

    pub(super) fn remove(&self, fingerprint: &str) -> Result<()> {
        self.anchor.remove_skill(&self.relative, fingerprint)
    }
}

pub(super) fn expand_home(path: &Path) -> Option<PathBuf> {
    match path.strip_prefix("~") {
        Ok(relative) => std::env::home_dir().map(|home| home.join(relative)),
        Err(_) => Some(path.to_owned()),
    }
}

pub(super) fn unavailable(error: &anyhow::Error) -> bool {
    #[cfg(unix)]
    if let Some(errno) = error.downcast_ref::<rustix::io::Errno>() {
        return matches!(
            *errno,
            rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR | rustix::io::Errno::LOOP
        );
    }
    error
        .downcast_ref::<std::io::Error>()
        .is_some_and(|error| matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory))
}
