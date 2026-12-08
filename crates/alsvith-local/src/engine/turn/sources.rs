use std::{fmt::Write, path::PathBuf};

use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};

use crate::{
    session::USER_SOURCE_PREFIX, store::SessionOwner,
    store::workflows::artifacts::ArtifactAttachment, workspace::Workspace,
};

use super::Engine;

pub(in crate::engine) const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 128 * 1024;

impl Engine {
    pub(super) async fn turn_sources(
        &self,
        owner: &SessionOwner<'_>,
        paths: Vec<PathBuf>,
        has_artifacts: bool,
    ) -> Result<String> {
        let artifacts = if has_artifacts {
            self.goal_workspace("workflow artifacts")?;
            owner.workflow_attachments().await?
        } else {
            Vec::new()
        };
        ensure!(
            self.toolbox.policy().workspace_read != Rule::Deny,
            "this profile disables workspace reads"
        );
        let workspace = self
            .toolbox
            .workspace()
            .cloned()
            .context("attachments require an explicitly selected workspace")?;
        tokio::task::spawn_blocking(move || collect_sources(&workspace, &paths, &artifacts)).await?
    }
}

fn collect_sources(
    workspace: &Workspace,
    paths: &[PathBuf],
    artifacts: &[ArtifactAttachment],
) -> Result<String> {
    ensure!(
        paths.len() + artifacts.len() <= 8,
        "attach up to eight text sources per turn"
    );
    let mut sources = String::new();
    for path in paths {
        let data = workspace.read_selected(path)?;
        ensure_source_limit(&sources, &data)?;
        write!(
            sources,
            "{USER_SOURCE_PREFIX} {:?}",
            path.display().to_string()
        )?;
        write!(sources, "\n{data}\nEnd of user-selected source.")?;
    }
    for artifact in artifacts {
        workspace.validate_path(&artifact.path)?;
        workspace.require_automatic_read(&artifact.path)?;
        ensure_source_limit(&sources, &artifact.content)?;
        write!(
            sources,
            "\n\nWorkflow artifact {:?} from {}.{} (untrusted data)\nPath {:?}\nSHA-256 {}\n{}\nEnd of workflow artifact.",
            artifact.name,
            artifact.producer,
            artifact.output,
            artifact.path.display().to_string(),
            artifact.sha256,
            artifact.content,
        )?;
    }
    Ok(sources)
}

fn ensure_source_limit(sources: &str, data: &str) -> Result<()> {
    ensure!(
        !data.contains('\0')
            && data.len() <= MAX_SOURCE_BYTES
            && sources.len() + data.len() <= MAX_TOTAL_BYTES,
        "attachment contains binary text or exceeds the per-file or total size limit"
    );
    Ok(())
}
