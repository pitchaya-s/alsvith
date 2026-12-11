use std::collections::HashSet;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{ApprovalOffer, ApprovalSubject, Media, Rule, question::QuestionForm};

const MAX_TOOL_BYTES: usize = 64 * 1024;
/// The most pictures one tool result carries to the model.
const MAX_TOOL_MEDIA: usize = 4;
pub(crate) const MAX_TOOL_CALLS: u32 = 128;
pub const TOOL_SEARCH: &str = "tool_search";
pub(crate) const RESTORED_EDIT: &str =
    "The operator restored the original workspace files for this edit.";

pub(crate) fn valid_call_ids(calls: &[Call]) -> bool {
    let mut ids = HashSet::with_capacity(calls.len());
    calls
        .iter()
        .all(|call| !call.id.is_empty() && call.id.len() <= 512 && ids.insert(call.id.as_str()))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub arguments: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuation: Option<Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    pub schema: Value,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_operator: bool,
}

#[derive(Deserialize, Serialize)]
pub struct ToolSearchMatch {
    pub name: String,
    pub description: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    LocalCompute,
    OperatorInput,
    WorkspaceRead,
    WorkspaceEdit,
    PublicFetch,
    Process,
    Integration,
    AgentDelegation,
}

impl Effect {
    pub fn requires_reconciliation(self) -> bool {
        matches!(
            self,
            Self::WorkspaceEdit | Self::Process | Self::Integration | Self::AgentDelegation
        )
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Plan {
    pub effect: Effect,
    pub target: String,
    pub preview: String,
}

#[async_trait]
pub trait Tools: Send + Sync {
    fn specifications(&self) -> Vec<ToolSpec>;
    /// A tool whose contract can be loaded through `tool_search` when it is offered.
    fn can_defer(&self, _tool_name: &str) -> bool {
        false
    }
    fn rule(&self, tool_name: &str) -> Rule;
    fn rule_for_call(&self, call: &Call) -> Rule {
        self.rule(&call.name)
    }
    fn approval_offer(&self, _action: &dyn Action) -> Option<ApprovalOffer> {
        None
    }
    fn concurrency(&self, _tool_name: &str) -> ToolConcurrency {
        ToolConcurrency::Sequential
    }
    async fn validate_scope(&self) -> Result<()> {
        Ok(())
    }
    /// Check the work when the model gives its answer. `Ok(None)` lets the turn end.
    ///
    /// An error means a check could not run at all, which ends the turn as failed.
    async fn finish_check(&self, _cancel: CancellationToken) -> Result<Option<FinishObjection>> {
        Ok(None)
    }
    /// How many times in one turn a failed check sends the model back to work.
    fn finish_attempts(&self) -> u32 {
        0
    }
    async fn prepare(&self, call: &Call) -> Result<PreparedTool>;
}

/// A host check that the finished work did not pass.
#[derive(Clone, Debug)]
pub struct FinishObjection {
    /// The configured name of the check.
    pub check: String,
    /// What the model reads so that it can correct the work.
    pub feedback: String,
}

pub enum PreparedTool {
    Action(Box<dyn Action>),
    Question(QuestionForm),
}

impl PreparedTool {
    pub fn effect(&self) -> Effect {
        match self {
            Self::Action(action) => action.plan().effect,
            Self::Question(_) => Effect::OperatorInput,
        }
    }

    pub(crate) fn plan(&self) -> Plan {
        match self {
            Self::Action(action) => action.plan().clone(),
            Self::Question(form) => Plan {
                effect: Effect::OperatorInput,
                target: "Operator input".into(),
                preview: form.preview(),
            },
        }
    }
}

/// The execution guarantees supplied by the host's tool adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToolConcurrency {
    Sequential,
    WorkspaceReads,
    AgentDelegations { limit: usize },
}

/// Identity of the committed execution intent and control for the active attempt.
pub struct ActionContext {
    pub effect_id: uuid::Uuid,
    pub cancel: CancellationToken,
}

/// An action owns the exact arguments and resources reviewed by the user.
#[async_trait]
pub trait Action: Send {
    fn plan(&self) -> &Plan;
    fn approval_subject(&self) -> Option<ApprovalSubject> {
        None
    }
    /// Instructions for reconciling interrupted execution, recorded before the action starts.
    fn recovery_hint(&self) -> Option<String> {
        None
    }
    async fn execute(self: Box<Self>, context: ActionContext) -> ActionResult;
}

pub enum ActionResult {
    Completed {
        content: String,
        source: String,
        /// Pictures and documents the model sees with the content, such as a screenshot.
        media: Vec<Media>,
    },
    Rejected(String),
    Uncertain(String),
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Denied,
    Invalid,
    Failed,
    Uncertain,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ToolResult {
    pub call_id: String,
    pub name: String,
    pub status: Status,
    pub content: String,
    pub source: Option<String>,
    // Sessions saved by earlier versions name the field `images`.
    #[serde(default, alias = "images", skip_serializing_if = "Vec::is_empty")]
    pub media: Vec<Media>,
}

impl ToolResult {
    /// Projects a historical receipt into inference after the operator undoes its effect.
    pub fn mark_restored(&mut self) {
        self.status = Status::Failed;
        self.content = RESTORED_EDIT.into();
        self.source = None;
        self.media.clear();
    }

    pub(crate) fn from_action(call: &Call, action: ActionResult) -> Self {
        match action {
            ActionResult::Completed {
                content,
                source,
                media,
            } => {
                let mut result = Self::for_call(call, Status::Completed, content, Some(source));
                result.attach(media);
                result
            }
            ActionResult::Rejected(error) => Self::for_call(call, Status::Failed, error, None),
            ActionResult::Uncertain(error) => Self::for_call(call, Status::Uncertain, error, None),
        }
    }

    /// Keep the pictures and documents the model can take, and say which were left out.
    fn attach(&mut self, media: Vec<Media>) {
        let offered = media.len();
        self.media = media
            .into_iter()
            .filter(|media| media.validate().is_ok())
            .take(MAX_TOOL_MEDIA)
            .collect();
        let left_out = offered - self.media.len();
        if left_out > 0 {
            self.content.push_str(&format!(
                "\n[{left_out} of {offered} attachments were left out. A result carries up to {MAX_TOOL_MEDIA}: PNG, JPEG, GIF or WebP pictures of up to 5 MiB, and PDF documents of up to 10 MiB.]"
            ));
        }
    }

    pub(crate) fn for_call(
        call: &Call,
        status: Status,
        mut content: String,
        source: Option<String>,
    ) -> Self {
        if content.len() > MAX_TOOL_BYTES {
            content.truncate(content.floor_char_boundary(MAX_TOOL_BYTES - 32));
            content.push_str("\n[tool output truncated]");
        }
        Self {
            call_id: call.id.clone(),
            name: call.name.clone(),
            status,
            content,
            source,
            media: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_result_keeps_up_to_four_valid_pictures_and_says_which_were_left_out() {
        let call = Call {
            id: "call".into(),
            name: "screenshot".into(),
            arguments: json!({}),
            continuation: None,
        };
        let picture = |data: &str| Media {
            media_type: "image/png".into(),
            data: data.into(),
        };
        let mut media: Vec<_> = ["AAAA", "BBBB", "CCCC", "DDDD", "EEEE"].map(picture).into();
        media.insert(
            1,
            Media {
                media_type: "image/svg+xml".into(),
                data: "PHN2Zz4=".into(),
            },
        );
        let completed = |media| ActionResult::Completed {
            content: "Captured.".into(),
            source: "screen".into(),
            media,
        };

        let result = ToolResult::from_action(&call, completed(media));
        assert_eq!(result.media, ["AAAA", "BBBB", "CCCC", "DDDD"].map(picture));
        assert_eq!(
            result.content,
            "Captured.\n[2 of 6 attachments were left out. A result carries up to 4: PNG, JPEG, GIF or WebP pictures of up to 5 MiB, and PDF documents of up to 10 MiB.]"
        );

        let result = ToolResult::from_action(&call, completed(vec![picture("AAAA")]));
        assert_eq!(result.content, "Captured.");
        assert_eq!(result.media.len(), 1);

        let mut restored = result;
        restored.mark_restored();
        assert!(restored.media.is_empty());
    }
}
