use std::collections::HashSet;

use anyhow::Result;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::{ApprovalOffer, ApprovalSubject, Rule, question::QuestionForm};

const MAX_TOOL_BYTES: usize = 64 * 1024;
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
    Completed { content: String, source: String },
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
}

impl ToolResult {
    /// Projects a historical receipt into inference after the operator undoes its effect.
    pub fn mark_restored(&mut self) {
        self.status = Status::Failed;
        self.content = RESTORED_EDIT.into();
        self.source = None;
    }

    pub(crate) fn from_action(call: &Call, action: ActionResult) -> Self {
        match action {
            ActionResult::Completed { content, source } => {
                Self::for_call(call, Status::Completed, content, Some(source))
            }
            ActionResult::Rejected(error) => Self::for_call(call, Status::Failed, error, None),
            ActionResult::Uncertain(error) => Self::for_call(call, Status::Uncertain, error, None),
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
        }
    }
}
