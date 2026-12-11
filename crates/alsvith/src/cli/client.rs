pub(super) mod transport;

use std::{
    io::{self, Write},
    path::Path,
};

use alsvith_local::{engine::Invocation, session::PlanLink};
use alsvith_protocol::{Command, Receipt, Recipient, Reply, Status, Submission, Watch};
use anyhow::{Result, bail, ensure};
use uuid::Uuid;

use crate::{Command as CliCommand, Delivery, safe_text};

use super::{queue::QueueCommand, sessions::SessionCommand};

pub(crate) async fn dispatch(path: &Path, command: Option<CliCommand>) -> Result<u8> {
    match command {
        Some(CliCommand::Run(args)) => {
            ensure!(
                args.delivery.background,
                "use run --background to submit to the queue supervisor"
            );
            let (invocation, delivery) = args.invocation()?;
            submit_background(path, invocation, delivery).await
        }
        Some(CliCommand::CodeReview(args)) => {
            ensure!(
                args.delivery.background,
                "use code-review --background to submit to the queue supervisor"
            );
            let (invocation, delivery) = args.invocation()?;
            submit_background(path, invocation, delivery).await
        }
        Some(CliCommand::Doctor) => {
            report_recipient(&describe(path).await?)?;
            Ok(0)
        }
        Some(CliCommand::Queue {
            command: QueueCommand::Show { request, json },
        }) => {
            report_receipt(
                &request_receipt(path, Command::Status { request }).await?,
                json,
            )?;
            Ok(0)
        }
        Some(CliCommand::Queue {
            command: QueueCommand::Cancel { request, json },
        }) => {
            report_receipt(
                &request_receipt(path, Command::Cancel { request }).await?,
                json,
            )?;
            Ok(0)
        }
        Some(CliCommand::Queue {
            command: QueueCommand::Pause { request, json },
        }) => {
            report_receipt(
                &request_receipt(
                    path,
                    Command::Pause {
                        request,
                        paused: true,
                    },
                )
                .await?,
                json,
            )?;
            Ok(0)
        }
        Some(CliCommand::Queue {
            command: QueueCommand::Resume { request, json },
        }) => {
            report_receipt(
                &request_receipt(
                    path,
                    Command::Pause {
                        request,
                        paused: false,
                    },
                )
                .await?,
                json,
            )?;
            Ok(0)
        }
        Some(CliCommand::Sessions {
            command:
                SessionCommand::Watch {
                    id,
                    range,
                    until_run,
                    poll_ms,
                },
        }) => {
            let follow = watch(
                path,
                Watch {
                    session: id,
                    after: range.after,
                    until_run,
                    include_content: range.include_content,
                    poll_ms: Some(poll_ms),
                },
            );
            tokio::select! {
                result = follow => result.map(|()| 0),
                cancelled = tokio::signal::ctrl_c() => {
                    cancelled?;
                    Ok(130)
                }
            }
        }
        Some(CliCommand::Review { command }) => {
            super::review::run(super::review::Access::Socket(path), command).await?;
            Ok(0)
        }
        Some(CliCommand::Question { command }) => {
            super::question::run(super::question::Access::Socket(path), command).await?;
            Ok(0)
        }
        Some(CliCommand::Plans { command }) => {
            super::plans::run(super::plans::Access::Socket(path), command).await?;
            Ok(0)
        }
        Some(CliCommand::Agents {
            command: super::agents::Command::Activity { parent, json },
        }) => {
            let Reply::Activity(activity) =
                transport::one_reply(path, Command::Activity { session: parent }).await?
            else {
                bail!("expected conversation activity from the supervisor");
            };
            super::agents::print_activity(&activity, json)?;
            Ok(0)
        }
        _ => bail!(
            "the control socket supports doctor, run and code-review with --background, queue controls, agents activity, review, question, plans and sessions watch"
        ),
    }
}

async fn submit_background(path: &Path, invocation: Invocation, delivery: Delivery) -> Result<u8> {
    ensure!(
        delivery.picture.is_empty(),
        "the queue supervisor does not take --picture. Run the turn without --background"
    );
    let recipient = describe(path).await?;
    if !delivery.output.json {
        report_recipient(&recipient)?;
    }
    let command = Command::Submit {
        submission: Submission {
            request: delivery.request_id.unwrap_or_else(Uuid::new_v4),
            resume: delivery.resume,
            recipient,
            prompt: invocation.prompt,
            attachments: delivery.attach,
            output_schema: invocation.output_schema,
            steer_run: invocation.steer_run,
            planning: invocation.planning.is_some(),
            source_plan: invocation.plan.map(PlanLink::draft),
            code_review: invocation.code_review.map(Box::new),
        },
    };
    let receipt = request_receipt(path, command).await?;
    report_receipt(&receipt, delivery.output.json)?;
    Ok(match receipt.status {
        Status::Queued | Status::Running | Status::Completed => 0,
        Status::Blocked => 3,
        Status::Cancelled => 130,
        Status::Failed | Status::NeedsReconciliation | Status::Interrupted => 4,
    })
}

async fn describe(path: &Path) -> Result<Recipient> {
    match transport::one_reply(path, Command::Describe).await? {
        Reply::Recipient(recipient) => Ok(recipient),
        _ => bail!("expected the supervisor's recipient details"),
    }
}

async fn request_receipt(path: &Path, command: Command) -> Result<Receipt> {
    match transport::one_reply(path, command).await? {
        Reply::Receipt(receipt) => Ok(receipt),
        _ => bail!("expected a queue receipt from the supervisor"),
    }
}

async fn watch(path: &Path, watch: Watch) -> Result<()> {
    let mut stream = transport::send(path, Command::Watch { watch }).await?;
    loop {
        match transport::receive(&mut stream).await? {
            Reply::Event(event) => {
                if let Err(error) = print_json(&event) {
                    if error
                        .downcast_ref::<io::Error>()
                        .is_some_and(|error| error.kind() == io::ErrorKind::BrokenPipe)
                    {
                        return Ok(());
                    }
                    return Err(error);
                }
            }
            Reply::End => return Ok(()),
            _ => bail!("unexpected reply while observing the session"),
        }
    }
}

fn report_recipient(recipient: &Recipient) -> Result<()> {
    let mut output = io::stderr().lock();
    writeln!(
        output,
        "{} · profile {}",
        safe_text(&recipient.model),
        safe_text(&recipient.profile)
    )?;
    if let Some(workspace) = &recipient.workspace {
        writeln!(
            output,
            "{} · {}",
            safe_text(workspace),
            if recipient.workspace_shared {
                "workspace sharing enabled"
            } else {
                "workspace sharing disabled"
            },
        )?;
    }
    Ok(())
}

fn report_receipt(receipt: &Receipt, json: bool) -> Result<()> {
    if json {
        return print_json(receipt);
    }
    let status = match (receipt.cancel_requested, receipt.pause_requested) {
        (true, _) if matches!(receipt.status, Status::Running) => "cancellation requested",
        (false, true) if matches!(receipt.status, Status::Running) => "pause requested",
        _ => receipt.status.as_str(),
    };
    writeln!(
        io::stdout().lock(),
        "{} · {} · session {}",
        receipt.request_id,
        status,
        receipt.session_id,
    )?;
    if let Some(detail) = &receipt.detail {
        eprintln!("{}", safe_text(detail));
    }
    Ok(())
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    let mut output = io::stdout().lock();
    writeln!(output, "{}", serde_json::to_string(value)?)?;
    output.flush()?;
    Ok(())
}
