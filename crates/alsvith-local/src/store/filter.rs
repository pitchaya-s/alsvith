#[derive(Clone, Default)]
pub enum WorkspaceFilter {
    #[default]
    Global,
    Workspace(Option<String>),
}

impl WorkspaceFilter {
    pub fn includes(&self, workspace: Option<&str>) -> bool {
        match self {
            Self::Global => true,
            Self::Workspace(path) => path.as_deref() == workspace,
        }
    }

    pub(super) fn parameters(&self) -> (bool, Option<&str>) {
        match self {
            Self::Global => (true, None),
            Self::Workspace(path) => (false, path.as_deref()),
        }
    }
}
use anyhow::{Context, Result};
use rusqlite::{Statement, ToSql};

use crate::session::{
    ArchiveView,
    organization::{folder, tags},
};

pub(super) const SESSION_FILTER: &str = "
    (:global OR s.workspace IS :workspace)
    AND (:archive = 'all' OR (o.archived_at IS NOT NULL) = (:archive = 'archived'))
    AND (:folder IS NULL OR o.folder = :folder
         OR substr(o.folder, 1, length(:folder) + 1) = (:folder || '/'))
    AND (:tags = '[]' OR NOT EXISTS (
         SELECT value FROM json_each(:tags)
         EXCEPT SELECT value FROM json_each(coalesce(o.tags, '[]'))
    ))";

#[derive(Clone)]
pub struct SessionFilter {
    workspace: WorkspaceFilter,
    archive: ArchiveView,
    folder: Option<String>,
    tags_json: String,
}

impl From<WorkspaceFilter> for SessionFilter {
    fn from(workspace: WorkspaceFilter) -> Self {
        Self {
            workspace,
            archive: ArchiveView::Active,
            folder: None,
            tags_json: "[]".into(),
        }
    }
}

impl SessionFilter {
    pub fn new(
        workspace: WorkspaceFilter,
        archive: ArchiveView,
        path: Option<&str>,
        labels: &[String],
    ) -> Result<Self> {
        Ok(Self {
            workspace,
            archive,
            folder: path.map(folder).transpose()?,
            tags_json: serde_json::to_string(&tags(labels)?)?,
        })
    }

    pub fn archive(&self) -> ArchiveView {
        self.archive
    }

    pub fn includes_unsaved(&self, workspace: Option<&str>) -> bool {
        self.archive != ArchiveView::Archived
            && self.folder.is_none()
            && self.tags_json == "[]"
            && self.workspace.includes(workspace)
    }

    pub(super) fn bind(&self, statement: &mut Statement<'_>) -> Result<()> {
        let (global, workspace) = self.workspace.parameters();
        for (name, value) in [
            (":global", &global as &dyn ToSql),
            (":workspace", &workspace),
            (":archive", &self.archive.name()),
            (":folder", &self.folder),
            (":tags", &self.tags_json),
        ] {
            bind(statement, name, value)?;
        }
        Ok(())
    }
}

pub(super) fn bind(statement: &mut Statement<'_>, name: &str, value: &dyn ToSql) -> Result<()> {
    let index = statement
        .parameter_index(name)?
        .with_context(|| format!("missing query parameter {name}"))?;
    statement.raw_bind_parameter(index, value)?;
    Ok(())
}
