use std::{fmt::Write, path::PathBuf};

use alsvith_core::{Image, MAX_IMAGE_FILE_BYTES, Rule};
use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};

use crate::{
    session::{USER_PICTURE_PREFIX, USER_SOURCE_PREFIX},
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
    pub(super) images: Vec<Image>,
}

impl Engine {
    pub(super) async fn turn_sources(
        &self,
        owner: &SessionOwner<'_>,
        paths: Vec<PathBuf>,
        has_artifacts: bool,
    ) -> Result<TurnSources> {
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
        let sources =
            tokio::task::spawn_blocking(move || collect_sources(&workspace, &paths, &artifacts))
                .await??;
        ensure!(
            sources.images.is_empty() || self.model.accepts_images(),
            "the model {:?} does not take pictures. Attach text files, or choose a model whose connection allows images",
            self.model.model_name()
        );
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
        let data = workspace.read_selected_bytes(path, MAX_IMAGE_FILE_BYTES)?;
        if let Some(media_type) = picture_type(&data) {
            sources.images.push(Image {
                media_type: media_type.into(),
                data: STANDARD.encode(&data),
            });
            write!(
                sources.text,
                "{USER_PICTURE_PREFIX} {name:?} is picture {} sent with this message.",
                sources.images.len()
            )?;
            continue;
        }
        let data = String::from_utf8(data).with_context(|| {
            format!("{name:?} is neither UTF-8 text nor a PNG, JPEG, GIF or WebP picture")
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

/// The media type of a picture file, judged by its first bytes rather than its name.
fn picture_type(data: &[u8]) -> Option<&'static str> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if data.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if data.len() >= 12 && data.starts_with(b"RIFF") && &data[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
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

#[cfg(test)]
mod tests {
    use super::picture_type;

    #[test]
    fn pictures_are_known_by_their_first_bytes() {
        assert_eq!(
            picture_type(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
            Some("image/png")
        );
        assert_eq!(
            picture_type(b"\xff\xd8\xff\xe0\0\x10JFIF"),
            Some("image/jpeg")
        );
        assert_eq!(picture_type(b"GIF89a\x01\0\x01\0"), Some("image/gif"));
        assert_eq!(picture_type(b"RIFF\x24\0\0\0WEBPVP8 "), Some("image/webp"));
        assert_eq!(picture_type(b"RIFF\x24\0\0\0WAVEfmt "), None);
        assert_eq!(picture_type(b"# A picture.png that is text"), None);
        assert_eq!(picture_type(b""), None);
    }
}
