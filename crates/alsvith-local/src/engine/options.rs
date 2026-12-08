use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::WorkspaceConfig;

#[derive(Clone, Default)]
pub enum WorkspaceSelection {
    #[default]
    Configured,
    Personal,
    Directory(PathBuf),
}

impl WorkspaceSelection {
    pub fn selected(path: Option<PathBuf>) -> Self {
        path.map_or(Self::Personal, Self::Directory)
    }

    pub fn resolve(&self, config: &WorkspaceConfig) -> Result<Option<PathBuf>> {
        let path = match self {
            Self::Configured => config.root.path(),
            Self::Personal => None,
            Self::Directory(path) => Some(path.as_path()),
        };
        let Some(path) = path else {
            return Ok(None);
        };
        let current = matches!(self, Self::Configured) && path == Path::new(".");
        if current && !cfg!(unix) {
            return Ok(None);
        }
        let root = path
            .canonicalize()
            .with_context(|| format!("open workspace {}", path.display()))?;
        if current && root.parent().is_none() {
            return Ok(None);
        }
        Ok(Some(root))
    }
}
