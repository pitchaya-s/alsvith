use std::{fmt::Write, path::PathBuf};

use alsvith_core::{
    DOCUMENT_MEDIA_TYPE, MAX_DOCUMENT_FILE_BYTES, MAX_IMAGE_FILE_BYTES, Media, Rule,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{
    config::MediaRefusal,
    session::{
        Excerpt, Picture, USER_DOCUMENT_PREFIX, USER_PICTURE_PREFIX, USER_SOURCE_PREFIX, media_type,
    },
    store::SessionOwner,
    store::workflows::artifacts::ArtifactAttachment,
    workspace::Workspace,
};

use super::Engine;

pub(in crate::engine) const MAX_SOURCE_BYTES: usize = 64 * 1024;
const MAX_TOTAL_BYTES: usize = 128 * 1024;

/// What the files attached to a turn add to its prompt.
#[derive(Debug, Default)]
pub(super) struct TurnSources {
    /// Text sources and the names of pictures, appended to the prompt.
    pub(super) text: String,
    pub(super) media: Vec<Media>,
}

impl Engine {
    pub(super) async fn turn_sources(
        &self,
        owner: &SessionOwner<'_>,
        paths: Vec<PathBuf>,
        pictures: Vec<Picture>,
        excerpts: Vec<Excerpt>,
        has_artifacts: bool,
    ) -> Result<TurnSources> {
        let artifacts = if has_artifacts {
            self.goal_workspace("workflow artifacts")?;
            owner.workflow_attachments().await?
        } else {
            Vec::new()
        };
        let mut sources = if paths.is_empty() && artifacts.is_empty() {
            TurnSources::default()
        } else {
            ensure!(
                self.toolbox.policy().workspace_read != Rule::Deny,
                "this profile disables workspace reads"
            );
            let workspace = self
                .toolbox
                .workspace()
                .cloned()
                .context("attachments require an explicitly selected workspace")?;
            tokio::task::spawn_blocking(move || collect_sources(&workspace, &paths, &artifacts))
                .await??
        };
        // Excerpts came with the prompt, so they need no workspace.
        for excerpt in excerpts {
            ensure_source_limit(&sources.text, &excerpt.text)?;
            write!(
                sources.text,
                "{USER_SOURCE_PREFIX} {:?}\n{}\nEnd of user-selected source.",
                excerpt.name, excerpt.text
            )?;
        }
        for picture in pictures {
            sources.media.push(picture.image);
            write!(
                sources.text,
                "{USER_PICTURE_PREFIX} {:?} is picture {} sent with this message.",
                picture.name,
                sources.media.len()
            )?;
        }
        let model = self.model.model_name();
        for media in &sources.media {
            match self.model.media_refusal(&media.media_type) {
                None => {}
                Some(MediaRefusal::NoPictures) => bail!(
                    "the model {model:?} does not take pictures. Attach text files, or choose a model whose connection allows images"
                ),
                Some(MediaRefusal::NoDocuments) => bail!(
                    "the model {model:?} does not read PDF documents. Attach text files, or choose a model whose connection allows documents"
                ),
                Some(MediaRefusal::MediaType) => bail!(
                    "the model {model:?} does not take {} pictures. Attach a PNG, JPEG or WebP picture instead",
                    media.media_type
                ),
            }
        }
        Ok(sources)
    }
}

fn collect_sources(
    workspace: &Workspace,
    paths: &[PathBuf],
    artifacts: &[ArtifactAttachment],
) -> Result<TurnSources> {
    ensure!(
        paths.len() + artifacts.len() <= 8,
        "attach up to eight sources per turn"
    );
    let mut sources = TurnSources::default();
    for path in paths {
        let name = path.display().to_string();
        let data = workspace.read_selected_bytes(path, MAX_DOCUMENT_FILE_BYTES)?;
        if let Some(media_type) = media_type(&data) {
            let document = media_type == DOCUMENT_MEDIA_TYPE;
            ensure!(
                document || data.len() <= MAX_IMAGE_FILE_BYTES,
                "{name:?} has {} bytes, more than the 5 MiB a picture can have",
                data.len()
            );
            sources.media.push(Media {
                media_type: media_type.into(),
                data: STANDARD.encode(&data),
            });
            let (prefix, kind) = if document {
                (USER_DOCUMENT_PREFIX, "document")
            } else {
                (USER_PICTURE_PREFIX, "picture")
            };
            write!(
                sources.text,
                "{prefix} {name:?} is {kind} {} sent with this message.",
                sources.media.len()
            )?;
            continue;
        }
        let data = String::from_utf8(data).with_context(|| {
            format!(
                "{name:?} is neither UTF-8 text, a PNG, JPEG, GIF or WebP picture, nor a PDF document"
            )
        })?;
        ensure_source_limit(&sources.text, &data)?;
        write!(sources.text, "{USER_SOURCE_PREFIX} {name:?}")?;
        write!(sources.text, "\n{data}\nEnd of user-selected source.")?;
    }
    for artifact in artifacts {
        workspace.validate_path(&artifact.path)?;
        workspace.require_automatic_read(&artifact.path)?;
        ensure_source_limit(&sources.text, &artifact.content)?;
        write!(
            sources.text,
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
