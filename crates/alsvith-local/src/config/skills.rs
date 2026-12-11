mod discovery;
mod overrides;
mod selection;

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::workspace::Workspace;

use super::{constrained_path, read_text, validate_id};
pub use discovery::{Catalog, Group, Matches, Removal, duplicate_warnings};
pub use overrides::Overrides;
pub use selection::{Discovery, Selector};

const MAX_FILE_BYTES: usize = 64 * 1024;
const MAX_METADATA_BYTES: usize = 16 * 1024;
const MAX_ENTRIES: usize = 256;
const INSTRUCTION_FILE: &str = "SKILL.md";

pub struct Library {
    config_root: PathBuf,
    settings: Discovery,
    workspace: Option<Arc<Workspace>>,
    workspace_reads: bool,
    overrides: Overrides,
    /// The skill directories of enabled plugins.
    plugins: Vec<PathBuf>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Installed,
    User,
    Plugin,
    Workspace,
    Explicit,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Self::Installed => "Installed",
            Self::User => "User",
            Self::Plugin => "Plugin",
            Self::Workspace => "Workspace",
            Self::Explicit => "Explicit path",
        }
    }
}

#[derive(Serialize)]
pub struct Summary {
    pub name: String,
    pub description: String,
    pub source: PathBuf,
    pub origin: Origin,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matches: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(Serialize)]
pub struct Document {
    #[serde(flatten)]
    pub summary: Summary,
    pub body: String,
}

impl Library {
    pub fn for_config(config: &Path) -> Self {
        let root = config
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        Self {
            config_root: root.to_owned(),
            settings: Discovery::default(),
            workspace: None,
            workspace_reads: true,
            overrides: Overrides::default(),
            plugins: Vec::new(),
        }
    }

    pub fn install(&self, source: &Path) -> Result<Summary> {
        ensure!(
            source.is_file(),
            "select a skill instruction file to install"
        );
        let content = read_text(source, MAX_FILE_BYTES)?;
        let mut summary = parse(&content, source.to_owned(), Origin::Installed)?.summary;
        let root = self.config_root.join("skills");
        fs::create_dir_all(&root)?;
        let root = constrained_path(&self.config_root, Path::new("skills"))?;
        let mut staging = tempfile::NamedTempFile::new_in(&root)?;
        staging.write_all(content.as_bytes())?;
        staging.as_file().sync_all()?;
        let directory = root.join(&summary.name);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                anyhow::bail!("skill {} already has a local directory", summary.name);
            }
            Err(error) => return Err(error).context("create the skill directory"),
        }
        summary.source = directory.join(INSTRUCTION_FILE);
        if let Err(error) = staging.persist_noclobber(&summary.source) {
            let _ = fs::remove_dir(directory);
            return Err(error).context("publish the skill instruction file");
        }
        Ok(summary)
    }
}

#[derive(Deserialize)]
struct Metadata {
    name: String,
    #[serde(default)]
    description: String,
}

fn parse(text: &str, source: PathBuf, origin: Origin) -> Result<Document> {
    let text = text.replace("\r\n", "\n");
    let text = text
        .strip_prefix("---\n")
        .context("skill requires Markdown front matter")?;
    let (metadata, body) = text
        .split_once("\n---\n")
        .context("unclosed skill front matter")?;
    ensure!(
        metadata.len() <= MAX_METADATA_BYTES,
        "skill front matter exceeds {MAX_METADATA_BYTES} bytes"
    );
    let mut options = serde_saphyr::Options::default();
    let mut budget = serde_saphyr::Budget::default();
    budget.max_depth = 16;
    budget.max_nodes = 2048;
    budget.max_aliases = 0;
    budget.max_anchors = 0;
    budget.max_total_scalar_bytes = MAX_METADATA_BYTES;
    options.budget = Some(budget);
    options.with_snippet = false;
    let Metadata { name, description } = serde_saphyr::from_str_with_options(metadata, options)
        .context("parse skill YAML front matter")?;
    validate_id(&name)?;
    ensure!(
        description.len() <= 1024,
        "skill description exceeds 1024 bytes"
    );
    Ok(Document {
        summary: Summary {
            name,
            description,
            source,
            origin,
            enabled: true,
            matches: None,
            issue: None,
        },
        body: body.into(),
    })
}
