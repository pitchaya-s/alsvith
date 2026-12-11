use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Status, ToolResult};

pub const QUESTION_TOOL: &str = "user_ask";
pub const MAX_QUESTIONS: usize = 6;
pub const MAX_CHOICES: usize = 8;
pub const MAX_ANSWER_BYTES: usize = 2048;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionForm {
    pub questions: Vec<Question>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    pub id: String,
    pub prompt: String,
    pub mode: QuestionMode,
    #[serde(default)]
    pub choices: Vec<Choice>,
    #[serde(default)]
    pub allow_text: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QuestionMode {
    Single,
    Multiple,
    Text,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Choice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum QuestionReply {
    Answered { answers: BTreeMap<String, Answer> },
    Skipped,
}

pub enum QuestionResponse {
    /// Wait for a reply from an operator attached to the journal.
    Journal,
    /// Persist the reply collected by the client owning the turn.
    Reply(QuestionReply),
    Unavailable,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Answer {
    Choices(Vec<String>),
    Text(String),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct QuestionRequest {
    pub id: Uuid,
    pub call_id: String,
    pub tool: String,
    pub form: QuestionForm,
}

impl QuestionForm {
    pub(crate) fn preview(&self) -> String {
        let mut preview = String::new();
        for question in &self.questions {
            preview.push_str(&question.prompt);
            preview.push('\n');
            for choice in &question.choices {
                preview.push_str(&format!("  {} · {}\n", choice.label, choice.detail));
            }
            if question.accepts_text() {
                preview.push_str("  Text answer allowed\n");
            }
            preview.push('\n');
        }
        preview
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            (1..=MAX_QUESTIONS).contains(&self.questions.len()),
            "a request needs between 1 and {MAX_QUESTIONS} questions"
        );
        let mut ids = BTreeSet::new();
        for question in &self.questions {
            ensure!(valid_id(&question.id), "invalid question ID");
            ensure!(
                ids.insert(&question.id),
                "duplicate question ID {:?}",
                question.id
            );
            question
                .validate()
                .with_context(|| format!("question {:?}", question.id))?;
        }
        Ok(())
    }

    pub fn validate_reply(&self, reply: &QuestionReply) -> Result<()> {
        let QuestionReply::Answered { answers } = reply else {
            return Ok(());
        };
        ensure!(
            answers.len() == self.questions.len(),
            "answer each question once"
        );
        for question in &self.questions {
            let answer = answers
                .get(&question.id)
                .with_context(|| format!("missing answer for {:?}", question.id))?;
            question
                .validate_answer(answer)
                .with_context(|| format!("answer for {:?}", question.id))?;
        }
        Ok(())
    }
}

impl Question {
    pub fn accepts_text(&self) -> bool {
        self.mode == QuestionMode::Text || self.allow_text
    }

    fn validate(&self) -> Result<()> {
        ensure!(
            !self.prompt.trim().is_empty() && valid_text(&self.prompt, 768, true),
            "invalid prompt text"
        );
        if self.mode == QuestionMode::Text {
            ensure!(self.choices.is_empty(), "text questions take no choices");
        } else {
            ensure!(
                (1..=MAX_CHOICES).contains(&self.choices.len()),
                "provide between 1 and {MAX_CHOICES} choices"
            );
        }
        let mut ids = BTreeSet::new();
        for choice in &self.choices {
            ensure!(valid_id(&choice.id), "invalid choice ID");
            ensure!(
                ids.insert(&choice.id),
                "duplicate choice ID {:?}",
                choice.id
            );
            ensure!(
                !choice.label.trim().is_empty() && valid_text(&choice.label, 120, false),
                "invalid choice label"
            );
            ensure!(
                valid_text(&choice.detail, 240, true),
                "invalid choice details"
            );
        }
        Ok(())
    }

    pub fn validate_answer(&self, answer: &Answer) -> Result<()> {
        match answer {
            Answer::Text(text) => {
                ensure!(
                    self.accepts_text(),
                    "this question requires a listed choice"
                );
                ensure!(
                    !text.trim().is_empty() && valid_text(text, MAX_ANSWER_BYTES, true),
                    "answer must contain 1 to {MAX_ANSWER_BYTES} bytes of text"
                );
            }
            Answer::Choices(selected) => {
                let maximum = match self.mode {
                    QuestionMode::Single => 1,
                    QuestionMode::Multiple => self.choices.len(),
                    QuestionMode::Text => 0,
                };
                ensure!(
                    (1..=maximum).contains(&selected.len()),
                    "incorrect number of selected choices"
                );
                let mut ids = BTreeSet::new();
                for id in selected {
                    ensure!(
                        self.choices.iter().any(|choice| &choice.id == id),
                        "unknown choice ID {id:?}"
                    );
                    ensure!(ids.insert(id), "choice ID {id:?} selected twice");
                }
            }
        }
        Ok(())
    }
}

impl QuestionRequest {
    pub fn result(&self, reply: &QuestionReply) -> Result<ToolResult> {
        self.form.validate_reply(reply)?;
        Ok(ToolResult {
            call_id: self.call_id.clone(),
            name: self.tool.clone(),
            status: match reply {
                QuestionReply::Answered { .. } => Status::Completed,
                QuestionReply::Skipped => Status::Denied,
            },
            content: serde_json::to_string(reply)?,
            source: Some("Operator response".into()),
            images: Vec::new(),
        })
    }
}

fn valid_id(value: &str) -> bool {
    (1..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_text(value: &str, limit: usize, multiline: bool) -> bool {
    value.len() <= limit
        && value.chars().all(|ch| {
            (multiline && matches!(ch, '\n' | '\t'))
                || (!ch.is_control()
                    && !matches!(ch, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
}
