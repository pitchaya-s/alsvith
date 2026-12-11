mod approval;
mod edit;
mod guides;
mod outline;
mod patch;
mod search;

use std::path::{Path, PathBuf};

use alsvith_core::{
    Action, ActionContext, ActionResult, ApprovalSubject, Call, DOCUMENT_MEDIA_TYPE, Effect,
    MAX_DOCUMENT_FILE_BYTES, MAX_IMAGE_FILE_BYTES, Media, Plan,
};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::{
    config::ConfigScope,
    lsp::LanguageServers,
    session::media_type,
    store::edits::EditRecorder,
    workspace::{EditBatch, FileChange, MAX_FILE_BYTES, Workspace},
};

use super::{arguments, catalog::effect};
use search::{PathFilter, Scan};

pub(crate) use guides::FolderGuides;
pub(super) use outline::{OUTLINE_TOOL, specification as outline_specification};
pub(super) use search::MAX_CONTEXT_LINES;

const MAX_RESULT: usize = 24 * 1024;
pub(super) const MAX_PATCH_BYTES: usize = 128 * 1024;
pub(super) const MAX_PATCH_STRIP: usize = 32;

pub(super) fn patch_permission(
    workspace: &Workspace,
    arguments: &serde_json::Value,
) -> Option<alsvith_core::Rule> {
    patch::permission(workspace, arguments)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    path: PathBuf,
    start_line: Option<usize>,
    lines: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    #[serde(default)]
    directory: PathBuf,
    glob: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    path: PathBuf,
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Replace {
    path: PathBuf,
    old: String,
    new: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

enum FileOperation {
    Read(Read),
    List(List, PathFilter),
    Search(Scan),
    Edit(EditBatch),
    Git,
}

struct FileAction {
    workspace: Workspace,
    plan: Plan,
    operation: FileOperation,
    edit_recorder: Option<EditRecorder>,
    scope: Option<ConfigScope>,
    guides: Option<FolderGuides>,
    /// The servers that report problems in the files an edit changes.
    language_servers: Option<LanguageServers>,
}

/// What a file tool works with besides its arguments.
pub(super) struct FileTools {
    pub edit_recorder: Option<EditRecorder>,
    pub scope: Option<ConfigScope>,
    pub guides: Option<FolderGuides>,
    pub language_servers: Option<LanguageServers>,
}

pub(super) fn prepare(
    call: Call,
    workspace: Workspace,
    FileTools {
        edit_recorder,
        scope,
        guides,
        language_servers,
    }: FileTools,
) -> Result<Box<dyn Action>> {
    if call.name == OUTLINE_TOOL {
        return outline::prepare(call.arguments, workspace);
    }
    let (target, preview, operation) = match call.name.as_str() {
        "files_read" => {
            let request: Read = arguments(call.arguments)?;
            ensure!(
                request.start_line.unwrap_or(1) > 0
                    && (1..=300).contains(&request.lines.unwrap_or(200)),
                "start_line must be positive and lines must be between 1 and 300"
            );
            (
                path_target(&request.path),
                "Read an excerpt from this file".into(),
                FileOperation::Read(request),
            )
        }
        "files_list" => {
            let request: List = arguments(call.arguments)?;
            let filter = PathFilter::new(request.glob.as_deref())?;
            let preview = match &request.glob {
                Some(glob) => format!("List accessible workspace files matching {glob:?}"),
                None => "List accessible workspace files".into(),
            };
            (
                path_target(&request.directory),
                preview,
                FileOperation::List(request, filter),
            )
        }
        "files_search" => {
            let scan = Scan::new(arguments(call.arguments)?)?;
            (
                path_target(&scan.directory),
                scan.preview(),
                FileOperation::Search(scan),
            )
        }
        "files_edit" => {
            let request: Edit = arguments(call.arguments)?;
            // A file in a folder that does not exist yet is a new file.
            let baseline = workspace.read_version_if_present(&request.path)?;
            edit::plan(vec![FileChange::replace(
                request.path,
                baseline,
                request.text,
            )])?
        }
        "files_replace" => {
            let request: Replace = arguments(call.arguments)?;
            let baseline = workspace
                .read_version(&request.path)?
                .context("snippet replacement requires an existing file")?;
            let text = edit::replace_once(
                std::str::from_utf8(&baseline.bytes)?,
                &request.old,
                &request.new,
            )?;
            edit::plan(vec![FileChange::replace(
                request.path,
                Some(baseline),
                text,
            )])?
        }
        "files_patch" => patch::Patch::deserialize(&call.arguments)?.plan(&workspace)?,
        "git_inspect" => {
            let _: Empty = arguments(call.arguments)?;
            (
                ".git/HEAD".into(),
                "Read Git HEAD and its loose reference".into(),
                FileOperation::Git,
            )
        }
        _ => bail!("unknown tool"),
    };
    let plan = Plan {
        effect: effect(&call.name).context("unknown tool")?,
        target,
        preview,
    };
    Ok(Box::new(FileAction {
        workspace,
        plan,
        operation,
        edit_recorder,
        scope,
        guides,
        language_servers,
    }))
}

#[async_trait]
impl Action for FileAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    fn approval_subject(&self) -> Option<ApprovalSubject> {
        self.subject()
    }

    fn recovery_hint(&self) -> Option<String> {
        match &self.operation {
            FileOperation::Edit(batch) => Some(batch.recovery_hint()),
            _ => None,
        }
    }

    async fn execute(
        self: Box<Self>,
        ActionContext { effect_id, cancel }: ActionContext,
    ) -> ActionResult {
        if cancel.is_cancelled() {
            return ActionResult::Rejected("action cancelled".into());
        }
        if let (FileOperation::Edit(batch), Some(recorder)) = (&self.operation, &self.edit_recorder)
            && let Err(error) = recorder.capture(effect_id, &self.workspace, batch).await
        {
            return ActionResult::Rejected(format!(
                "could not save original workspace contents: {error:#}"
            ));
        }
        let target = self.plan.target.clone();
        let effect = self.plan.effect;
        let review = self.edit_review();
        let result = match tokio::task::spawn_blocking(move || self.apply(&cancel)).await {
            Ok(result) => result,
            Err(_) if effect == Effect::WorkspaceEdit => {
                ActionResult::Uncertain(format!("edit worker stopped while applying {target}"))
            }
            Err(_) => ActionResult::Rejected("read worker stopped".into()),
        };
        match (result, review) {
            (
                ActionResult::Completed {
                    content,
                    source,
                    media,
                },
                Some((servers, workspace, paths)),
            ) => {
                let report = servers.after_edit(&workspace, &paths).await;
                ActionResult::Completed {
                    content: content + &report,
                    source,
                    media,
                }
            }
            (result, _) => result,
        }
    }
}

impl FileAction {
    /// The servers and the files they check once this edit is applied. Deleted files and
    /// unchanged ones are left out.
    fn edit_review(&self) -> Option<(LanguageServers, Workspace, Vec<String>)> {
        let FileOperation::Edit(batch) = &self.operation else {
            return None;
        };
        let servers = self.language_servers.clone()?;
        let paths: Vec<String> = batch
            .changes
            .iter()
            .filter(|change| change.replacement.is_some() && change.is_change())
            .filter_map(|change| change.path.to_str().map(str::to_owned))
            .collect();
        (!paths.is_empty()).then(|| (servers, self.workspace.clone(), paths))
    }

    fn apply(self, cancel: &CancellationToken) -> ActionResult {
        if cancel.is_cancelled() {
            return ActionResult::Rejected("action cancelled".into());
        }
        let source = self.plan.target;
        let mut media = Vec::new();
        let result = match self.operation {
            FileOperation::Read(read) => {
                read_file(&self.workspace, &read).map(|(mut text, image)| {
                    media.extend(image);
                    if let Some(guides) = &self.guides {
                        text.push_str(&guides.for_read(&self.workspace, &read.path));
                    }
                    text
                })
            }
            FileOperation::List(list, filter) => filter.list(
                &self.workspace,
                &list.directory,
                list.glob.as_deref(),
                cancel,
            ),
            FileOperation::Search(scan) => scan.run(&self.workspace, cancel),
            FileOperation::Edit(batch) => {
                let scope = self.scope.as_ref().map_or(Ok(()), ConfigScope::validate);
                if let Err(error) = scope.and_then(|()| self.workspace.validate_scope()) {
                    return ActionResult::Rejected(format!("{error:#}"));
                }
                return batch.execute(&self.workspace, source, cancel);
            }
            FileOperation::Git => self.workspace.git_head(),
        };
        match result {
            Ok(content) => ActionResult::Completed {
                content,
                source,
                media,
            },
            Err(error) => ActionResult::Rejected(error.to_string()),
        }
    }
}

fn path_target(path: &Path) -> String {
    if path.as_os_str().is_empty() {
        ".".into()
    } else {
        path.display().to_string()
    }
}

/// A numbered excerpt of a text file, or the whole picture or PDF document when the file
/// holds one.
fn read_file(workspace: &Workspace, request: &Read) -> Result<(String, Option<Media>)> {
    let data = workspace.read_selected_bytes(&request.path, MAX_DOCUMENT_FILE_BYTES)?;
    if let Some(media_type) = media_type(&data) {
        let path = request.path.display();
        let kind = if media_type == DOCUMENT_MEDIA_TYPE {
            "a PDF document"
        } else {
            ensure!(
                data.len() <= MAX_IMAGE_FILE_BYTES,
                "{path} has {} bytes, more than the 5 MiB a picture can have",
                data.len()
            );
            "a picture"
        };
        let note = format!(
            "{path} is {kind} ({media_type}, {} bytes), attached to this result.\n",
            data.len()
        );
        let media = Media {
            media_type: media_type.into(),
            data: STANDARD.encode(&data),
        };
        return Ok((note, Some(media)));
    }
    ensure!(
        data.len() <= MAX_FILE_BYTES,
        "{} has {} bytes; a text file can be read when it has up to {MAX_FILE_BYTES}",
        request.path.display(),
        data.len()
    );
    let file = String::from_utf8(data).context(
        "only UTF-8 text files, PNG, JPEG, GIF or WebP pictures, and PDF documents can be read",
    )?;
    let start = request.start_line.unwrap_or(1) - 1;
    let end = request.lines.unwrap_or(200);
    let mut content = String::new();
    for (index, line) in file.lines().enumerate().skip(start).take(end) {
        if !append(&mut content, &format!("{}: {line}\n", index + 1)) {
            break;
        }
    }
    Ok((content, None))
}

fn append(output: &mut String, text: &str) -> bool {
    let limit = MAX_RESULT.saturating_sub(output.len() + 32);
    if text.len() > limit {
        output.push_str(&text[..text.floor_char_boundary(limit)]);
        output.push_str("\n[output truncated]");
        false
    } else {
        output.push_str(text);
        true
    }
}
