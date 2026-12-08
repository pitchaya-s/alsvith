use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use alsvith_core::question::{QuestionForm, QuestionReply};
use alsvith_local::service::SessionService;
use alsvith_protocol::{Command as Request, QuestionRecord, Reply};
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use uuid::Uuid;

use crate::safe_text;

#[derive(Subcommand)]
pub(crate) enum Command {
    /// List pending questions in a conversation and its children.
    List {
        session: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show the prompts and answer IDs for a pending question.
    Show {
        id: Uuid,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Submit a JSON object keyed by question ID. Read stdin when PATH is -.
    Answer {
        id: Uuid,
        /// Read answers from this file, or use '-' for stdin.
        #[arg(long, value_name = "PATH", default_value = "-")]
        from: PathBuf,
    },
    /// Skip this question and let the model continue.
    Skip { id: Uuid },
}

pub(crate) enum Access<'a> {
    Local(&'a SessionService),
    #[cfg(unix)]
    Socket(&'a Path),
}

pub(crate) async fn run(access: Access<'_>, command: Command) -> Result<()> {
    let (request, json, replying) = match command {
        Command::List { session, json } => (Request::ListQuestions { session }, json, false),
        Command::Show { id, json } => (Request::ShowQuestion { id }, json, false),
        Command::Answer { id, from } => (
            Request::ReplyToQuestion {
                id,
                reply: serde_json::to_value(read_reply(&from)?)?,
            },
            false,
            true,
        ),
        Command::Skip { id } => (
            Request::ReplyToQuestion {
                id,
                reply: serde_json::to_value(QuestionReply::Skipped)?,
            },
            false,
            true,
        ),
    };
    let reply = match access {
        #[cfg(unix)]
        Access::Socket(path) => super::client::transport::one_reply(path, request).await?,
        Access::Local(service) => match request {
            Request::ListQuestions { session } => {
                Reply::Questions(service.list_questions(session).await?)
            }
            Request::ShowQuestion { id } => Reply::Question(service.question(id).await?),
            Request::ReplyToQuestion { id, reply } => Reply::Question(
                service
                    .answer_question(id, serde_json::from_value(reply)?)
                    .await?,
            ),
            _ => unreachable!("question command only constructs question requests"),
        },
    };
    let mut out = io::stdout().lock();
    match reply {
        Reply::Questions(questions) if json => {
            writeln!(out, "{}", serde_json::to_string(&questions)?)?
        }
        Reply::Questions(questions) => {
            if questions.is_empty() {
                writeln!(out, "No questions are waiting for this conversation.")?;
            }
            for entry in questions {
                let form: QuestionForm = serde_json::from_value(entry.form.clone())?;
                write_summary(&mut out, &entry, form.questions.len())?;
            }
        }
        Reply::Question(entry) if replying => {
            writeln!(out, "Reply recorded · {}", entry.target.id)?
        }
        Reply::Question(entry) if json => writeln!(out, "{}", serde_json::to_string(&entry)?)?,
        Reply::Question(entry) => {
            let form: QuestionForm = serde_json::from_value(entry.form.clone())?;
            write_summary(&mut out, &entry, form.questions.len())?;
            for question in form.questions {
                writeln!(
                    out,
                    "\n{} · {:?}\n{}",
                    question.id,
                    question.mode,
                    safe_text(&question.prompt)
                )?;
                for choice in &question.choices {
                    writeln!(out, "  {} · {}", choice.id, safe_text(&choice.label))?;
                    if !choice.detail.is_empty() {
                        writeln!(out, "    {}", safe_text(&choice.detail))?;
                    }
                }
                if question.accepts_text() {
                    writeln!(out, "  Text answer allowed")?;
                }
            }
            writeln!(
                out,
                "\nUse alsvth question answer {} to submit JSON.",
                entry.target.id
            )?;
        }
        _ => anyhow::bail!("expected an operator question reply"),
    }
    Ok(())
}

fn write_summary(out: &mut impl Write, entry: &QuestionRecord, count: usize) -> Result<()> {
    writeln!(
        out,
        "{} · {count} questions · session {}",
        entry.target.id, entry.target.task.session_id
    )?;
    Ok(())
}

fn read_reply(path: &Path) -> Result<QuestionReply> {
    const MAX_REPLY: u64 = 32 * 1024;
    let input: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(path).with_context(|| format!("open {}", path.display()))?)
    };
    let mut json = Vec::new();
    input.take(MAX_REPLY + 1).read_to_end(&mut json)?;
    ensure!(
        json.len() as u64 <= MAX_REPLY,
        "answer file exceeds {MAX_REPLY} bytes"
    );
    let answers = serde_json::from_slice(&json).context("read answers keyed by question ID")?;
    Ok(QuestionReply::Answered { answers })
}
