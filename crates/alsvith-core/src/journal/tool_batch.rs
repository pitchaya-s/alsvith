use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    Call, Effect, EventBody, Review, Status, ToolResult,
    question::{QuestionReply, QuestionRequest},
};

pub(crate) struct OpenQuestion {
    pub(crate) request: Box<QuestionRequest>,
    pub(crate) reply: Option<QuestionReply>,
}

/// Checks the durable tool lifecycle within one model reply.
#[derive(Default)]
pub struct ToolBatchState {
    review: Option<Uuid>,
    actions: HashMap<String, (Uuid, Effect)>,
    question: Option<OpenQuestion>,
}

impl ToolBatchState {
    /// Applies a tool event to the ordered suffix of calls that still need receipts.
    /// Returns false for events outside the tool lifecycle.
    pub fn record(&mut self, pending: &[Call], event: &EventBody) -> Result<bool> {
        let next = pending.first();
        match event {
            EventBody::ApprovalRequired { review } => ensure!(
                self.begin_review(pending, review),
                "approval does not match a pending tool proposal in the journal"
            ),
            EventBody::ApprovalResolved { id, .. } => {
                ensure!(
                    self.review == Some(*id),
                    "approval decision does not match an open review in the journal"
                );
                self.review = None;
            }
            EventBody::ApprovalReused { call_id, tool, .. } => ensure!(
                self.is_idle()
                    && next.is_some_and(|call| call.id == *call_id && call.name == *tool),
                "saved approval does not match the next tool proposal in the journal"
            ),
            EventBody::QuestionAsked { question } => self.begin_question(next, question)?,
            EventBody::QuestionReplied { id, reply } => self.answer_question(*id, reply)?,
            EventBody::ToolStarted {
                id,
                call_id,
                name,
                plan,
                ..
            } => ensure!(
                self.begin_action(pending, call_id, name, *id, plan.effect),
                "tool start does not match a pending proposal in the journal"
            ),
            EventBody::ToolFinished { id, result } => self.finish_action(next, *id, result)?,
            _ => return Ok(false),
        }
        Ok(true)
    }

    pub fn is_idle(&self) -> bool {
        self.review.is_none() && self.actions.is_empty() && self.question.is_none()
    }

    fn begin_review(&mut self, calls: &[Call], review: &Review) -> bool {
        let parallel = review.call_id.is_some() && review.plan.effect == Effect::AgentDelegation;
        if self.review.is_some()
            || self.question.is_some()
            || (!parallel && !self.actions.is_empty())
        {
            return false;
        }
        if parallel && !self.has_only(Effect::AgentDelegation) {
            return false;
        }
        let call = if parallel {
            calls
                .iter()
                .take_while(|call| call.name == review.tool)
                .find(|call| review.call_id.as_deref() == Some(call.id.as_str()))
        } else {
            calls.first()
        };
        if call.is_none_or(|call| {
            call.name != review.tool
                || review.call_id.as_ref().is_some_and(|id| id != &call.id)
                || self.actions.contains_key(&call.id)
        }) {
            return false;
        }
        self.review = Some(review.id);
        true
    }

    pub(crate) fn close_review(&mut self) -> Option<Uuid> {
        self.review.take()
    }

    fn begin_question(&mut self, next: Option<&Call>, request: &QuestionRequest) -> Result<()> {
        ensure!(
            self.is_idle()
                && next.is_some_and(|call| call.id == request.call_id && call.name == request.tool),
            "question does not match the next model proposal"
        );
        request.form.validate()?;
        self.question = Some(OpenQuestion {
            request: Box::new(request.clone()),
            reply: None,
        });
        Ok(())
    }

    fn answer_question(&mut self, id: Uuid, reply: &QuestionReply) -> Result<()> {
        let question = self
            .question
            .as_mut()
            .filter(|question| question.request.id == id && question.reply.is_none())
            .context("answer does not match a pending question in the journal")?;
        question.request.form.validate_reply(reply)?;
        question.reply = Some(reply.clone());
        Ok(())
    }

    pub(crate) fn question(&self) -> Option<&OpenQuestion> {
        self.question.as_ref()
    }

    fn begin_action(
        &mut self,
        calls: &[Call],
        call_id: &str,
        name: &str,
        id: Uuid,
        effect: Effect,
    ) -> bool {
        if self.review.is_some()
            || self.question.is_some()
            || self.actions.contains_key(call_id)
            || !self.has_only(effect)
        {
            return false;
        }
        let call = match effect {
            Effect::WorkspaceRead => calls.iter().find(|call| call.id == call_id),
            Effect::AgentDelegation => calls
                .iter()
                .take_while(|call| call.name == name)
                .find(|call| call.id == call_id),
            _ if self.actions.is_empty() => calls.first().filter(|call| call.id == call_id),
            _ => None,
        };
        if call.is_none_or(|call| call.name != name) {
            return false;
        }
        self.actions.insert(call_id.to_owned(), (id, effect));
        true
    }

    pub(crate) fn action(&self, call: &str) -> Option<(Uuid, Effect)> {
        self.actions.get(call).copied()
    }

    fn finish_action(
        &mut self,
        next: Option<&Call>,
        id: Option<Uuid>,
        result: &ToolResult,
    ) -> Result<()> {
        let has_receipt_origin = match result.status {
            Status::Completed => {
                id.is_some()
                    || self.question.as_ref().is_some_and(|question| {
                        matches!(question.reply, Some(QuestionReply::Answered { .. }))
                    })
            }
            Status::Uncertain => id.is_some(),
            _ => true,
        };
        ensure!(
            has_receipt_origin
                && self.review.is_none()
                && next.is_some_and(|call| call.id == result.call_id && call.name == result.name)
                && self.action(&result.call_id).map(|(id, _)| id) == id
                && self.question.as_ref().is_none_or(
                    |question| id.is_none() && result.call_id == question.request.call_id
                ),
            "tool receipt does not match its proposal in the journal"
        );
        self.actions.remove(&result.call_id);
        self.question = None;
        Ok(())
    }

    fn has_only(&self, effect: Effect) -> bool {
        self.actions.values().all(|(_, pending)| *pending == effect)
    }
}
