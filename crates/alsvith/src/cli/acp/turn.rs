use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use agent_client_protocol::{
    JsonRpcRequest, Result as AcpResult,
    schema::{
        ContentBlock, ContentChunk, EmbeddedResourceResource, ImageContent, PermissionOption,
        PermissionOptionKind, Plan as EditorPlan, PlanEntry, PlanEntryPriority, PlanEntryStatus,
        PromptResponse, RequestPermissionOutcome, RequestPermissionRequest, SessionId,
        SessionNotification, SessionUpdate, StopReason, ToolCall, ToolCallContent, ToolCallId,
        ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    },
};
use alsvith_core::{
    Decision, Effect, Event, EventBody, Media, Plan, Review, Reviewer, Status,
    question::{QuestionRequest, QuestionResponse},
};
use alsvith_local::{
    engine::{Engine, Invocation, PreparedCommand, RunSignals},
    session::{Excerpt, Picture, RequestStatus, media_line, user_prompt},
    tools::{TodoList, TodoStatus},
};
use anyhow::{Result, bail, ensure};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use tokio::sync::{Semaphore, oneshot};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use super::{Connection, Session, commands, invalid, operation, questions};
use crate::{review_text, safe_text};

const ALLOW: &str = "allow-once";
const DENY: &str = "reject-once";

fn invocation(prompt: Vec<ContentBlock>, engine: &Engine) -> Result<PreparedCommand> {
    let mut invocation = Invocation::default();
    let mut saw_text = false;
    let mut command: Option<(String, String)> = None;
    for block in prompt {
        match block {
            ContentBlock::Text(content) => {
                // Resource names are context. Only the first explicit text can invoke a command.
                if !saw_text && !content.text.trim().is_empty() {
                    saw_text = true;
                    if let Some((name, argument)) = commands::split(engine, &content.text) {
                        command = Some((name.to_owned(), argument.to_owned()));
                        continue;
                    }
                }
                if let Some((_, arguments)) = &mut command {
                    append(arguments, &content.text);
                } else {
                    append(&mut invocation.prompt, &content.text);
                }
            }
            ContentBlock::ResourceLink(link) => {
                if let Some(relative) = workspace_path(engine, &link.uri)
                    && !invocation.attachments.contains(&relative)
                {
                    invocation.attachments.push(relative);
                }
                append(
                    &mut invocation.prompt,
                    &format!("{} ({})", link.name, link.uri),
                );
            }
            ContentBlock::Image(image) => {
                let data = STANDARD.decode(image.data)?;
                let picture = Picture::from_file("Image from editor".into(), &data)?;
                ensure!(
                    picture.image.media_type == image.mime_type,
                    "image type differs from its contents"
                );
                invocation.pictures.push(picture);
            }
            // Editors send a selection or an unsaved file as an embedded resource.
            ContentBlock::Resource(embedded) => match embedded.resource {
                EmbeddedResourceResource::TextResourceContents(resource) => {
                    // Text from a workspace file follows the rules for attaching that file.
                    if let Some(relative) = workspace_path(engine, &resource.uri) {
                        let access = engine.file_access(&relative)?;
                        ensure!(
                            access.attachment,
                            "{} is kept from the model{}",
                            relative.display(),
                            access
                                .blocked
                                .map(|reason| format!(": {reason}"))
                                .unwrap_or_default()
                        );
                    }
                    invocation.excerpts.push(Excerpt {
                        name: resource.uri,
                        text: resource.text,
                    });
                }
                EmbeddedResourceResource::BlobResourceContents(resource) => {
                    let data = STANDARD.decode(resource.blob)?;
                    invocation
                        .pictures
                        .push(Picture::from_file(resource.uri, &data).map_err(|error| {
                            error.context("an embedded binary resource must be a picture")
                        })?);
                }
                _ => bail!("embedded resources hold text or a picture"),
            },
            _ => bail!("prompt supports text, resource links, embedded resources, and images"),
        }
    }
    if let Some((name, arguments)) = command {
        let mut prepared = commands::prepare(engine, &name, &arguments)?;
        // Keep resource captions out of the command arguments, especially Git revisions.
        if !invocation.prompt.trim().is_empty() {
            append(&mut prepared.invocation.prompt, invocation.prompt.trim());
        }
        prepared
            .invocation
            .attachments
            .extend(invocation.attachments);
        prepared.invocation.pictures.extend(invocation.pictures);
        prepared.invocation.excerpts.extend(invocation.excerpts);
        prepared.invocation.validate()?;
        return Ok(prepared);
    }
    if invocation.prompt.trim().is_empty() {
        if !invocation.excerpts.is_empty() {
            invocation.prompt = "Consider the attached content.".into();
        } else if !invocation.pictures.is_empty() {
            invocation.prompt = "Consider the attached image content.".into();
        }
    }
    invocation.validate()?;
    Ok(invocation.into())
}

/// The workspace-relative path of a `file:` URI inside the workspace.
fn workspace_path(engine: &Engine, uri: &str) -> Option<PathBuf> {
    let workspace = engine.workspace.as_deref()?;
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    let relative = path.strip_prefix(Path::new(workspace)).ok()?;
    (!relative.as_os_str().is_empty()).then(|| relative.to_owned())
}

fn append(prompt: &mut String, text: &str) {
    if !prompt.is_empty() {
        prompt.push('\n');
    }
    prompt.push_str(text);
}

pub(super) async fn prompt(
    editor: &Session,
    session: Uuid,
    blocks: Vec<ContentBlock>,
    connection: Connection,
    cancel: CancellationToken,
    interactions: Arc<Semaphore>,
    forms: bool,
) -> AcpResult<PromptResponse> {
    let current = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Ok(PromptResponse::new(StopReason::Cancelled)),
        guard = editor.engine.lock() => guard,
    };
    let engine = current.clone();
    let scope = engine.clone();
    let preparing = tokio::task::spawn_blocking(move || invocation(blocks, &scope));
    let PreparedCommand {
        invocation,
        warnings,
    } = tokio::select! {
        _ = cancel.cancelled() => return Ok(PromptResponse::new(StopReason::Cancelled)),
        result = preparing => result.map_err(|error| operation(error.into()))?.map_err(invalid)?,
    };
    let resume = engine
        .matches_session_scope(session)
        .await
        .map_err(operation)?;
    if cancel.is_cancelled() {
        return Ok(PromptResponse::new(StopReason::Cancelled));
    }
    let receipt = engine
        .enqueue(session, resume, Uuid::new_v4(), invocation)
        .await
        .map_err(operation)?;
    drop(current);

    let updates = Arc::new(Updates::new(session, connection));
    let send_updates = updates.clone();
    let emit_cancel = cancel.clone();
    let submission = engine
        .run_submission(
            receipt,
            RunSignals {
                reviewer: Arc::new(EditorReviewer {
                    updates,
                    cancel: cancel.clone(),
                    interactions,
                    forms,
                }),
                emit: Arc::new(move |event| {
                    if send_updates.record(event, false).is_err() {
                        emit_cancel.cancel();
                    }
                }),
                cancel: cancel.clone(),
            },
        )
        .await
        .map_err(operation)?;
    let receipt = submission.receipt;
    if !submission.executed
        && matches!(
            receipt.status,
            RequestStatus::Queued | RequestStatus::Running
        )
    {
        engine
            .store
            .cancel_request(receipt.request_id)
            .await
            .map_err(operation)?;
        if cancel.is_cancelled() {
            return Ok(PromptResponse::new(StopReason::Cancelled));
        }
        return Err(operation(anyhow::anyhow!(
            "this session has other work waiting or running. Retry after it settles"
        )));
    }
    let reason = match receipt.status {
        RequestStatus::Completed => StopReason::EndTurn,
        RequestStatus::Cancelled => StopReason::Cancelled,
        _ => {
            return Err(operation(anyhow::anyhow!(
                "{}",
                receipt.detail.unwrap_or_else(|| format!(
                    "request {} is {}",
                    receipt.request_id,
                    receipt.status.as_str()
                ))
            )));
        }
    };
    let mut response = PromptResponse::new(reason);
    if !warnings.is_empty() {
        let warnings: Vec<_> = warnings.iter().map(|warning| safe_text(warning)).collect();
        response = response.meta(serde_json::Map::from_iter([(
            "alsvith".into(),
            serde_json::json!({"warnings": warnings}),
        )]));
    }
    Ok(response)
}

pub(super) async fn replay(
    engine: &Engine,
    session: Uuid,
    connection: Connection,
    shutdown: CancellationToken,
) -> AcpResult<()> {
    let updates = Updates::new(session, connection);
    engine
        .store
        .visit_conversation_events(session, move |event| {
            ensure!(!shutdown.is_cancelled(), "editor connection closed");
            updates.record(event, true)?;
            Ok(())
        })
        .await
        .map_err(operation)
}

struct Updates {
    connection: Connection,
    session: Uuid,
    id: SessionId,
    progress: Mutex<Progress>,
}

#[derive(Default)]
struct Progress {
    run: Option<Uuid>,
    streamed: bool,
    calls: HashSet<ToolCallId>,
    pending: HashMap<String, Uuid>,
}

impl Updates {
    fn new(session: Uuid, connection: Connection) -> Self {
        Self {
            connection,
            session,
            id: session.to_string().into(),
            progress: Mutex::default(),
        }
    }

    fn send(&self, update: SessionUpdate) -> AcpResult<()> {
        self.connection
            .send_notification(SessionNotification::new(self.id.clone(), update))
    }

    fn record(&self, event: Event, history: bool) -> AcpResult<()> {
        if event.session_id != self.session {
            return Ok(());
        }
        let mut progress = self.progress.lock().unwrap();
        if progress.run != Some(event.run_id) {
            *progress = Progress {
                run: Some(event.run_id),
                ..Progress::default()
            };
        }
        match event.body {
            EventBody::UserMessage { text, media } if history => {
                self.send(SessionUpdate::UserMessageChunk(ContentChunk::new(
                    user_prompt(&text).into(),
                )))?;
                // Editors show pictures. Documents are named instead of sent back.
                if media.iter().any(Media::is_document)
                    && let Some(line) = media_line(&text, media.len())
                {
                    self.send(SessionUpdate::UserMessageChunk(ContentChunk::new(
                        format!("\n{line}").into(),
                    )))?;
                }
                for image in media.into_iter().filter(|media| !media.is_document()) {
                    self.send(SessionUpdate::UserMessageChunk(ContentChunk::new(
                        ContentBlock::Image(ImageContent::new(image.data, image.media_type)),
                    )))?;
                }
            }
            EventBody::UserSteering {
                text, check: None, ..
            } if history => {
                self.send(SessionUpdate::UserMessageChunk(ContentChunk::new(
                    text.into(),
                )))?;
            }
            EventBody::TextDelta { text, .. } => {
                progress.streamed = true;
                self.send(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                    text.into(),
                )))?;
            }
            EventBody::ReasoningSummaryDelta { text, .. } => {
                self.send(SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                    text.into(),
                )))?;
            }
            EventBody::ModelFinished {
                response,
                reasoning_summary,
            } => {
                let streamed = std::mem::take(&mut progress.streamed);
                if history && !reasoning_summary.is_empty() {
                    self.send(SessionUpdate::AgentThoughtChunk(ContentChunk::new(
                        reasoning_summary.into(),
                    )))?;
                }
                if !streamed && !response.text.is_empty() {
                    self.send(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                        response.text.into(),
                    )))?;
                }
            }
            EventBody::ApprovalRequired { review } => {
                if let Some(call) = review.call_id {
                    progress.pending.insert(call, review.id);
                }
                self.tool(
                    &mut progress,
                    review.id.to_string().into(),
                    &review.tool,
                    Some(&review.plan),
                    ToolCallStatus::Pending,
                    preview(&review.plan),
                )?;
            }
            EventBody::QuestionAsked { question } => {
                progress.pending.insert(question.call_id, question.id);
                self.tool(
                    &mut progress,
                    question.id.to_string().into(),
                    &question.tool,
                    None,
                    ToolCallStatus::Pending,
                    vec![text_content(questions::preview(&question.form))],
                )?;
            }
            EventBody::ToolStarted {
                id,
                call_id,
                name,
                plan,
                ..
            } => {
                progress.pending.remove(&call_id);
                self.tool(
                    &mut progress,
                    id.to_string().into(),
                    &name,
                    Some(&plan),
                    ToolCallStatus::InProgress,
                    preview(&plan),
                )?;
            }
            EventBody::ToolFinished { id, result } => {
                let todo = TodoList::from_result(&result);
                let id = id
                    .or_else(|| progress.pending.remove(&result.call_id))
                    .map_or_else(
                        || {
                            ToolCallId::new(format!(
                                "{}:{}",
                                event.run_id,
                                event.sequence.unwrap_or_default()
                            ))
                        },
                        |id| id.to_string().into(),
                    );
                let status = if result.status == Status::Completed {
                    ToolCallStatus::Completed
                } else {
                    ToolCallStatus::Failed
                };
                // The result's text already names any document, which editors cannot show.
                let mut content = vec![text_content(result.content)];
                content.extend(
                    result
                        .media
                        .into_iter()
                        .filter(|media| !media.is_document())
                        .map(|image| {
                            ContentBlock::Image(ImageContent::new(image.data, image.media_type))
                                .into()
                        }),
                );
                self.tool(&mut progress, id, &result.name, None, status, content)?;
                if let Some(list) = todo {
                    let entries = list
                        .items
                        .into_iter()
                        .map(|item| {
                            let status = match item.status {
                                TodoStatus::Pending => PlanEntryStatus::Pending,
                                TodoStatus::InProgress => PlanEntryStatus::InProgress,
                                TodoStatus::Done => PlanEntryStatus::Completed,
                            };
                            PlanEntry::new(item.text, PlanEntryPriority::Medium, status)
                        })
                        .collect();
                    self.send(SessionUpdate::Plan(EditorPlan::new(entries)))?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn tool(
        &self,
        progress: &mut Progress,
        id: ToolCallId,
        name: &str,
        plan: Option<&Plan>,
        status: ToolCallStatus,
        content: Vec<ToolCallContent>,
    ) -> AcpResult<()> {
        if !progress.calls.insert(id.clone()) {
            return self.send(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                id,
                ToolCallUpdateFields::new().status(status).content(content),
            )));
        }
        let (title, kind) = plan.map_or_else(
            || (safe_text(name), ToolKind::Other),
            |plan| (tool_title(name, plan), tool_kind(plan.effect)),
        );
        self.send(SessionUpdate::ToolCall(
            ToolCall::new(id, title)
                .kind(kind)
                .status(status)
                .content(content),
        ))
    }
}

struct EditorReviewer {
    updates: Arc<Updates>,
    cancel: CancellationToken,
    interactions: Arc<Semaphore>,
    forms: bool,
}

impl EditorReviewer {
    async fn request<T: JsonRpcRequest>(&self, request: T) -> Option<T::Response>
    where
        T::Response: Send,
    {
        if self.cancel.is_cancelled() {
            return None;
        }
        let permit = self.interactions.clone().try_acquire_owned().ok()?;
        let (reply, response) = oneshot::channel();
        // Count unanswered client requests even after the engine cancels their turns.
        self.updates
            .connection
            .send_request(request)
            .on_receiving_result(move |result| async move {
                let _permit = permit;
                let _ = reply.send(result);
                Ok(())
            })
            .ok()?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => None,
            result = response => result.ok().and_then(Result::ok),
        }
    }
}

#[async_trait]
impl Reviewer for EditorReviewer {
    async fn review(&self, review: Review) -> Decision {
        let request = RequestPermissionRequest::new(
            self.updates.id.clone(),
            ToolCallUpdate::new(
                review.id.to_string(),
                ToolCallUpdateFields::new()
                    .title(tool_title(&review.tool, &review.plan))
                    .kind(tool_kind(review.plan.effect))
                    .content(preview(&review.plan)),
            ),
            vec![
                PermissionOption::new(ALLOW, "Allow once", PermissionOptionKind::AllowOnce),
                PermissionOption::new(DENY, "Reject", PermissionOptionKind::RejectOnce),
            ],
        );
        match self.request(request).await.map(|value| value.outcome) {
            Some(RequestPermissionOutcome::Selected(choice)) => match choice.option_id.0.as_ref() {
                ALLOW => Decision::Approve,
                DENY => Decision::Decline,
                _ => Decision::Unavailable,
            },
            _ => Decision::Unavailable,
        }
    }

    fn accepts_questions(&self) -> bool {
        self.forms
    }

    async fn ask_question(&self, question: &QuestionRequest) -> QuestionResponse {
        if !self.forms {
            return QuestionResponse::Unavailable;
        }
        let request = questions::request(self.updates.id.clone(), question);
        self.request(request)
            .await
            .and_then(|response| questions::reply(&question.form, response.action))
            .map_or(QuestionResponse::Unavailable, QuestionResponse::Reply)
    }
}

fn tool_title(name: &str, plan: &Plan) -> String {
    review_text(&format!("{name} · {}", plan.target))
}

fn tool_kind(effect: Effect) -> ToolKind {
    match effect {
        Effect::WorkspaceRead => ToolKind::Read,
        Effect::WorkspaceEdit => ToolKind::Edit,
        Effect::Process => ToolKind::Execute,
        Effect::PublicFetch => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

fn preview(plan: &Plan) -> Vec<ToolCallContent> {
    vec![text_content(review_text(&plan.preview))]
}

fn text_content(text: String) -> ToolCallContent {
    text.into()
}
