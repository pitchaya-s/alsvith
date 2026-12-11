use std::{
    fs,
    future::Future,
    io::{self, IsTerminal, Write},
    path::Path,
    sync::Arc,
};

use alsvith_core::{Decision, Event, EventBody, MAX_IMAGE_FILE_BYTES, Model, Review, Reviewer};
use alsvith_local::session::{Picture, RequestStatus, Scheduling, TurnReceipt};
use alsvith_local::{
    engine::{Engine, Invocation, RunSignals},
    store::Store,
};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{Delivery, RunOutput, review_text, safe_text};

use super::queue::print_receipt;

pub(crate) async fn one_turn(
    engine: Engine,
    mut invocation: Invocation,
    delivery: Delivery,
) -> Result<u8> {
    validate_output(delivery.output)?;
    let request = delivery.request_id.unwrap_or_else(Uuid::new_v4);
    let session = delivery.resume.unwrap_or(request);
    let resume = delivery.resume.is_some();
    invocation.attachments = delivery.attach;
    invocation.pictures = delivery
        .picture
        .iter()
        .map(|path| picture(path))
        .collect::<Result<_>>()?;
    if delivery.background {
        invocation.scheduling = Scheduling::Background;
    }
    if delivery.enqueue || delivery.background {
        let receipt = engine.enqueue(session, resume, request, invocation).await?;
        print_receipt(&receipt, delivery.output.json)?;
        return Ok(match receipt.status {
            RequestStatus::Queued | RequestStatus::Running => 0,
            status => exit_status(status),
        });
    }

    let result = with_run_signals(&engine, session, delivery.output, |signals| {
        engine.submit(session, resume, request, invocation, signals)
    })
    .await;
    match result {
        Ok(submission) => report_run(&submission.receipt, delivery.output, submission.executed),
        Err(error) => Ok(report_failure(session, error)),
    }
}

pub(crate) async fn run_queued(engine: Engine, session: Uuid, output: RunOutput) -> Result<u8> {
    validate_output(output)?;
    let result = with_run_signals(&engine, session, output, |signals| {
        engine.run_queued(session, None, signals)
    })
    .await;
    match result {
        Ok(Some(receipt)) => report_run(&receipt, output, true),
        Ok(None) => {
            if !output.json {
                eprintln!(
                    "No on-demand request ran. Check the session queue. Background requests use alsvth queue serve."
                );
            }
            Ok(0)
        }
        Err(error) => Ok(report_failure(session, error)),
    }
}

pub(crate) async fn recover(
    engine: Engine,
    session: Uuid,
    request: Uuid,
    output: RunOutput,
) -> Result<u8> {
    validate_output(output)?;
    let result = with_run_signals(&engine, session, output, |signals| {
        engine.recover_request(session, request, signals)
    })
    .await;
    match result {
        Ok(receipt) => report_run(&receipt, output, true),
        Err(error) => Ok(report_failure(session, error)),
    }
}

/// A picture file named on the command line, called by its file name.
fn picture(path: &Path) -> Result<Picture> {
    let shown = path.display();
    let size = fs::metadata(path)
        .with_context(|| format!("read the picture {shown}"))?
        .len();
    ensure!(
        size <= MAX_IMAGE_FILE_BYTES as u64,
        "the picture {shown} has {size} bytes, more than the 5 MiB a picture can have"
    );
    let data = fs::read(path).with_context(|| format!("read the picture {shown}"))?;
    let name: String = path
        .file_name()
        .map(|name| name.to_string_lossy())
        .unwrap_or_default()
        .chars()
        .filter(|character| !character.is_control())
        .take(80)
        .collect();
    let name = if name.is_empty() {
        "picture".into()
    } else {
        name
    };
    Picture::from_file(name, &data).with_context(|| format!("{shown} cannot be sent"))
}

pub(super) fn validate_output(output: RunOutput) -> Result<()> {
    ensure!(
        !output.review || (io::stdin().is_terminal() && io::stderr().is_terminal()),
        "--review requires an attached terminal"
    );
    Ok(())
}

async fn with_run_signals<T, F, Fut>(
    engine: &Engine,
    session: Uuid,
    output: RunOutput,
    execute: F,
) -> Result<T>
where
    F: FnOnce(RunSignals) -> Fut,
    Fut: Future<Output = Result<T>>,
{
    for notice in &engine.connection_notices {
        eprintln!("{}", safe_text(&notice.to_string()));
    }
    if !output.json {
        eprintln!("{}", safe_text(engine.model.label()));
        if let Some(workspace) = &engine.workspace {
            eprintln!(
                "Workspace: {} · {}",
                safe_text(workspace),
                if engine.workspace_shared {
                    "eligible content can be sent to the selected model"
                } else {
                    "content sharing disabled"
                }
            );
        }
    }
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let interrupt = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            signal_cancel.cancel();
        }
    });
    let emit_cancel = cancel.clone();
    let reviewer = if output.wait_for_review {
        HeadlessReview::LocalClient {
            store: engine.store.clone(),
            session,
        }
    } else if output.review {
        HeadlessReview::Terminal {
            cancel: cancel.clone(),
        }
    } else {
        HeadlessReview::Unavailable
    };
    let result = execute(RunSignals {
        reviewer: Arc::new(reviewer),
        emit: Arc::new(move |event| {
            if print_event(&event, output.json).is_err() {
                emit_cancel.cancel();
            }
        }),
        cancel,
    })
    .await;
    interrupt.abort();
    result
}

fn report_run(receipt: &TurnReceipt, output: RunOutput, executed: bool) -> Result<u8> {
    if !executed || receipt.first_sequence.is_none() {
        print_receipt(receipt, output.json)?;
    } else {
        if !output.json {
            println!();
        }
        if let Some(detail) = &receipt.detail {
            eprintln!("{}", safe_text(detail));
        }
        if !output.json {
            eprintln!(
                "Session {} · request {}",
                receipt.session_id, receipt.request_id
            );
        }
    }
    Ok(exit_status(receipt.status))
}

fn report_failure(session: Uuid, error: anyhow::Error) -> u8 {
    eprintln!("{} · session {session}", safe_text(&format!("{error:#}")));
    4
}

fn exit_status(status: RequestStatus) -> u8 {
    match status {
        RequestStatus::Completed => 0,
        RequestStatus::Queued | RequestStatus::Running => 5,
        RequestStatus::Blocked => 3,
        RequestStatus::Cancelled => 130,
        RequestStatus::Failed | RequestStatus::Interrupted | RequestStatus::NeedsReconciliation => {
            4
        }
    }
}

pub(super) fn print_event(event: &Event, json: bool) -> Result<()> {
    if json {
        let mut stdout = io::stdout().lock();
        if matches!(event.body, EventBody::ApprovalRequired { .. }) {
            let review = alsvith_local::service::project_observation(event.clone(), true)?;
            serde_json::to_writer(&mut stdout, &review)?;
        } else {
            serde_json::to_writer(&mut stdout, event)?;
        }
        writeln!(stdout)?;
        stdout.flush()?;
    } else {
        match &event.body {
            EventBody::TextDelta { text, .. } => {
                let mut stdout = io::stdout().lock();
                write!(stdout, "{}", safe_text(text))?;
                stdout.flush()?;
            }
            EventBody::RunFinished {
                structured_output: Some(value),
                ..
            } => {
                let mut stdout = io::stdout().lock();
                serde_json::to_writer(&mut stdout, value)?;
                stdout.flush()?;
            }
            EventBody::ToolFinished { result, .. } => {
                eprintln!(
                    "\n{} · {:?}{}",
                    safe_text(&result.name),
                    result.status,
                    result
                        .source
                        .as_ref()
                        .map(|source| format!(" · {}", safe_text(source)))
                        .unwrap_or_default()
                );
            }
            EventBody::ModelStarted {
                context: Some(context),
                ..
            } if context.excerpted_tool_results > 0 => {
                eprintln!(
                    "Tool results sent as excerpts · {}",
                    context.excerpted_tool_results
                );
            }
            EventBody::ContextCompactionStarted {
                through_sequence, ..
            } => {
                eprintln!("Summarizing earlier context through event {through_sequence}");
            }
            EventBody::RunRecovered { next_step, .. } => {
                eprintln!("Resuming the interrupted run at model step {next_step}");
            }
            EventBody::ContextOverflowRetry { .. } => {
                eprintln!("Model context limit · retrying with less context");
            }
            EventBody::ContextCompactionFailed { reason } => {
                eprintln!("Context summary unavailable · {}", safe_text(reason));
            }
            EventBody::McpUnavailable { server, summary } => {
                eprintln!(
                    "MCP {} unavailable · {}",
                    safe_text(server),
                    safe_text(summary)
                );
            }
            EventBody::QuestionAsked { question } => {
                eprintln!(
                    "Waiting for an answer · alsvth question show {}",
                    question.id
                );
            }
            _ => {}
        }
    }
    Ok(())
}

enum HeadlessReview {
    Unavailable,
    Terminal { cancel: CancellationToken },
    LocalClient { store: Store, session: Uuid },
}

#[async_trait]
impl Reviewer for HeadlessReview {
    fn accepts_questions(&self) -> bool {
        matches!(self, Self::LocalClient { .. })
    }

    async fn review(&self, request: Review) -> Decision {
        match self {
            Self::Unavailable => Decision::Unavailable,
            Self::Terminal { cancel } => review_in_terminal(request, cancel).await,
            Self::LocalClient { store, session } => {
                let decision = store
                    .request_review(*session, request, |review| {
                        eprintln!("Waiting for review · {}", review.id)
                    })
                    .await;
                match decision {
                    Ok(decision) => decision,
                    Err(error) => {
                        eprintln!("Review unavailable · {}", safe_text(&format!("{error:#}")));
                        Decision::Unavailable
                    }
                }
            }
        }
    }
}

async fn review_in_terminal(request: Review, cancel: &CancellationToken) -> Decision {
    eprintln!(
        "\nReview {} · {}\n{}\nPress y to approve or n to decline.",
        safe_text(&request.tool),
        safe_text(&request.plan.target),
        review_text(&request.plan.preview)
    );
    if crossterm::terminal::enable_raw_mode().is_err() {
        return Decision::Unavailable;
    }
    struct Restore;
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = crossterm::execute!(io::stderr(), crossterm::event::DisableBracketedPaste);
            let _ = crossterm::terminal::disable_raw_mode();
        }
    }
    let _restore = Restore;
    if crossterm::execute!(io::stderr(), crossterm::event::EnableBracketedPaste).is_err() {
        return Decision::Unavailable;
    }
    use crossterm::event::{Event as Input, EventStream, KeyCode, KeyEventKind, KeyModifiers};
    let mut events = EventStream::new();
    while let Some(Ok(event)) = events.next().await {
        if let Input::Key(key) = event
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Char('y' | 'Y')
                    if key.modifiers.is_empty() || key.modifiers == KeyModifiers::SHIFT =>
                {
                    return Decision::Approve;
                }
                KeyCode::Char('n' | 'N') | KeyCode::Esc => return Decision::Decline,
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    cancel.cancel();
                    return Decision::Decline;
                }
                _ => {}
            }
        }
    }
    Decision::Unavailable
}
