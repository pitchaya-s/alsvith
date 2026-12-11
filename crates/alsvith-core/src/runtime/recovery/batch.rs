use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    ActionResult, Call, Completion, Effect, EventBody, Status, ToolBatchState, ToolResult,
    tools::RESTORED_EDIT,
};

pub(super) struct ToolBatch {
    pub(super) reply: Completion,
    pub(super) receipts: Vec<ToolResult>,
    state: ToolBatchState,
}

impl ToolBatch {
    pub(super) fn new(reply: Completion) -> Self {
        Self {
            reply,
            receipts: Vec::new(),
            state: ToolBatchState::default(),
        }
    }

    pub(super) fn remaining(&self) -> &[Call] {
        &self.reply.calls[self.receipts.len()..]
    }

    fn next_call(&self) -> Option<&Call> {
        self.remaining().first()
    }

    pub(super) fn is_idle(&self) -> bool {
        self.state.is_idle()
    }

    pub(super) fn record(&mut self, event: EventBody) -> Result<()> {
        let pending = &self.reply.calls[self.receipts.len()..];
        self.state.record(pending, &event)?;
        if let EventBody::ToolFinished { result, .. } = event {
            self.receipts.push(result);
        }
        Ok(())
    }

    fn close_call(
        &mut self,
        boundary: &mut Vec<EventBody>,
        id: Option<Uuid>,
        result: ToolResult,
    ) -> Result<()> {
        let event = EventBody::ToolFinished { id, result };
        self.record(event.clone())?;
        boundary.push(event);
        Ok(())
    }

    pub(super) fn close_interrupted(
        &mut self,
        reconciled: &HashMap<Uuid, bool>,
        mut observations: HashMap<Uuid, ActionResult>,
        boundary: &mut Vec<EventBody>,
    ) -> Result<()> {
        if let Some(question) = self.state.question() {
            let result = if let Some(reply) = &question.reply {
                question.request.result(reply)?
            } else {
                ToolResult {
                    call_id: question.request.call_id.clone(),
                    name: question.request.tool.clone(),
                    status: Status::Denied,
                    content: "The owner exited while waiting for an operator answer. Ask again if needed.".into(),
                    source: None,
                    images: Vec::new(),
                }
            };
            self.close_call(boundary, None, result)?;
        }
        if let Some(id) = self.state.close_review() {
            boundary.push(EventBody::ApprovalResolved {
                id,
                approved: false,
            });
        }
        while let Some(call) = self.next_call() {
            let intent = self.state.action(&call.id);
            if let Some((id, Effect::AgentDelegation)) = intent
                && !reconciled.contains_key(&id)
                && let Some(observed) = observations.remove(&id)
            {
                let result = ToolResult::from_action(call, observed);
                ensure!(
                    result.status != Status::Uncertain,
                    "a recovered child result must have a known outcome"
                );
                self.close_call(boundary, Some(id), result)?;
                continue;
            }
            let (id, status, content) = match intent {
                Some((id, effect)) if effect.requires_reconciliation() => {
                    let restored = reconciled
                        .get(&id)
                        .with_context(|| format!("acknowledge effect {id} before recovering"))?;
                    (
                        Some(id),
                        Status::Failed,
                        if *restored {
                            RESTORED_EDIT
                        } else {
                            "The owner exited without recording the effect's result. The user acknowledged its uncertain outcome."
                        },
                    )
                }
                Some((id, _)) => (
                    Some(id),
                    Status::Failed,
                    "The owner exited before recording this read's result.",
                ),
                None => (
                    None,
                    Status::Denied,
                    "This proposal was skipped when the owner exited. Any new request requires the current permission policy.",
                ),
            };
            let result = ToolResult {
                call_id: call.id.clone(),
                name: call.name.clone(),
                status,
                content: content.into(),
                source: None,
                images: Vec::new(),
            };
            self.close_call(boundary, id, result)?;
        }
        Ok(())
    }
}
