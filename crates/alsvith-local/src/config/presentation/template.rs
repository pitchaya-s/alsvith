use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, Serializer, de::value::StrDeserializer};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Token {
    Title,
    Workspace,
    Agent,
    Model,
    Policy,
    Context,
    Tokens,
    Cost,
    Latency,
    Display,
    Metadata,
    Mode,
    AttachmentCount,
    #[serde(rename = "status.left")]
    StatusLeft,
    #[serde(rename = "status.center")]
    StatusCenter,
    #[serde(rename = "status.right")]
    StatusRight,
    #[serde(rename = "tool.label")]
    ToolLabel,
    #[serde(rename = "tool.name")]
    ToolName,
    #[serde(rename = "tool.source")]
    ToolSource,
    #[serde(rename = "tool.status")]
    ToolStatus,
}

impl Token {
    fn scope(self) -> Scope {
        match self {
            Self::ToolLabel | Self::ToolName | Self::ToolSource | Self::ToolStatus => Scope::Tool,
            _ => Scope::Chrome,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    HasMetadata,
    HasRequest,
    HasContext,
    HasCost,
    HasDisplay,
    HasAttachments,
    HasStatusLeft,
    HasStatusCenter,
    HasStatusRight,
    EditorFocused,
    TranscriptFocused,
    Streaming,
    ReviewPending,
    QuestionPending,
    #[serde(rename = "tool.has_source")]
    ToolHasSource,
    #[serde(rename = "tool.expanded")]
    ToolExpanded,
}

impl Condition {
    pub(super) fn scope(self) -> Scope {
        match self {
            Self::ToolHasSource | Self::ToolExpanded => Scope::Tool,
            _ => Scope::Chrome,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Scope {
    Chrome,
    Tool,
}

#[derive(Clone, Debug)]
enum Part {
    Text(String),
    Value(Token),
    When(Condition),
    End,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct Template {
    source: String,
    parts: Vec<Part>,
}

impl Template {
    pub(super) fn source(&self) -> &str {
        &self.source
    }

    pub(super) fn validate(&self, scope: Scope) -> Result<()> {
        for part in &self.parts {
            match part {
                Part::Value(token) => ensure!(
                    token.scope() == scope,
                    "token {token:?} is unavailable here"
                ),
                Part::When(condition) => ensure!(
                    condition.scope() == scope,
                    "condition {condition:?} is unavailable here"
                ),
                _ => {}
            }
        }
        Ok(())
    }

    pub fn render<'a>(
        &self,
        value: impl Fn(Token) -> &'a str,
        test: impl Fn(Condition) -> bool,
    ) -> String {
        let mut result = String::new();
        let mut visible = true;
        for part in &self.parts {
            match part {
                Part::Text(text) if visible => result.push_str(text),
                Part::Value(token) if visible => result.push_str(value(*token)),
                Part::When(condition) => visible = test(*condition),
                Part::End => visible = true,
                _ => {}
            }
        }
        result
    }
}

impl TryFrom<String> for Template {
    type Error = anyhow::Error;

    fn try_from(source: String) -> Result<Self> {
        ensure!(
            source.len() <= 512,
            "presentation templates support up to 512 bytes"
        );
        ensure!(
            !source.chars().any(char::is_control),
            "presentation templates must be single-line text without control characters"
        );
        let mut parts = Vec::new();
        let mut rest = source.as_str();
        let mut inside_condition = false;
        while let Some(index) = rest.find(['{', '}']) {
            if index > 0 {
                parts.push(Part::Text(rest[..index].into()));
            }
            let tail = &rest[index..];
            if tail.starts_with("{{") || tail.starts_with("}}") {
                parts.push(Part::Text(tail[..1].into()));
                rest = &tail[2..];
                continue;
            }
            let Some((tag, remaining)) =
                tail.strip_prefix('{').and_then(|tail| tail.split_once('}'))
            else {
                bail!("unmatched brace in presentation template");
            };
            let part = if let Some(name) = tag.strip_prefix('?') {
                ensure!(
                    !inside_condition,
                    "nested template conditions are unsupported"
                );
                inside_condition = true;
                Part::When(Condition::from_str(name)?)
            } else if tag == "/" {
                ensure!(
                    inside_condition,
                    "template condition close has no opening condition"
                );
                inside_condition = false;
                Part::End
            } else {
                Part::Value(
                    Token::deserialize(StrDeserializer::<serde::de::value::Error>::new(tag))
                        .with_context(|| format!("unknown presentation token {tag:?}"))?,
                )
            };
            parts.push(part);
            rest = remaining;
        }
        ensure!(
            !inside_condition,
            "unclosed presentation template condition"
        );
        if !rest.is_empty() {
            parts.push(Part::Text(rest.into()));
        }
        Ok(Self { source, parts })
    }
}

impl Serialize for Template {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.source)
    }
}

impl FromStr for Condition {
    type Err = anyhow::Error;

    fn from_str(name: &str) -> Result<Self> {
        Self::deserialize(StrDeserializer::<serde::de::value::Error>::new(name))
            .with_context(|| format!("unknown presentation condition {name:?}"))
    }
}

impl std::hash::Hash for Template {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.source.hash(state);
    }
}
