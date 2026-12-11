use crate::session::{RequestStatus, Scheduling, TurnReceipt};
use alsvith_core::{Event, EventBody, Image};
use alsvith_protocol::{Effect, Observation, Plan, ProposedReview, Receipt, Review, Status};
use anyhow::{Context, Result};
use serde_json::{Map, Value};

use crate::store::PendingReview;

pub(super) fn review(entry: PendingReview) -> Review {
    Review {
        session_id: entry.session_id,
        run_id: entry.run_id,
        request_id: entry.request_id,
        sequence: entry.sequence,
        approved: entry.approved,
        review: proposal(entry.review),
    }
}

pub(super) fn proposal(proposal: alsvith_core::Review) -> ProposedReview {
    let effect = match proposal.plan.effect {
        alsvith_core::Effect::LocalCompute => Effect::LocalCompute,
        alsvith_core::Effect::OperatorInput => Effect::OperatorInput,
        alsvith_core::Effect::WorkspaceRead => Effect::WorkspaceRead,
        alsvith_core::Effect::WorkspaceEdit => Effect::WorkspaceEdit,
        alsvith_core::Effect::PublicFetch => Effect::PublicFetch,
        alsvith_core::Effect::Process => Effect::Process,
        alsvith_core::Effect::Integration => Effect::Integration,
        alsvith_core::Effect::AgentDelegation => Effect::AgentDelegation,
    };
    ProposedReview {
        id: proposal.id,
        call_id: proposal.call_id,
        tool: proposal.tool,
        plan: Plan {
            effect,
            target: proposal.plan.target,
            preview: proposal.plan.preview,
        },
        remember: proposal
            .remember
            .map(|offer| alsvith_protocol::ApprovalOffer {
                summary: offer.summary,
                max_seconds: offer.max_seconds,
            }),
    }
}

pub(super) fn receipt(receipt: TurnReceipt) -> Receipt {
    let status = match receipt.status {
        RequestStatus::Queued => Status::Queued,
        RequestStatus::Running => Status::Running,
        RequestStatus::Completed => Status::Completed,
        RequestStatus::Blocked => Status::Blocked,
        RequestStatus::Cancelled => Status::Cancelled,
        RequestStatus::Failed => Status::Failed,
        RequestStatus::NeedsReconciliation => Status::NeedsReconciliation,
        RequestStatus::Interrupted => Status::Interrupted,
    };
    Receipt {
        request_id: receipt.request_id,
        session_id: receipt.session_id,
        profile: receipt.profile,
        agent: receipt.agent,
        status,
        background: receipt.scheduling == Scheduling::Background,
        cancel_requested: receipt.cancel_requested,
        pause_requested: receipt.pause_requested,
        first_sequence: receipt.first_sequence,
        last_sequence: receipt.last_sequence,
        detail: receipt.detail,
    }
}

/// What watchers learn about a picture: its type and size, not its data, so replies stay small.
fn picture_summaries(images: &[Image]) -> Value {
    images
        .iter()
        .map(|image| {
            serde_json::json!({
                "media_type": image.media_type,
                "bytes": image.file_bytes(),
            })
        })
        .collect()
}

pub fn observation(event: Event, include_content: bool) -> Result<Observation> {
    let mut tool_pictures = None;
    let mut body = event.body;
    if let EventBody::ToolFinished { result, .. } = &mut body
        && !result.images.is_empty()
    {
        tool_pictures = Some(picture_summaries(&std::mem::take(&mut result.images)));
    }
    let (event_name, content) = match body {
        EventBody::ApprovalRequired { review } => {
            let mut content = Map::new();
            if include_content {
                content.insert("review".into(), serde_json::to_value(proposal(review))?);
            }
            ("approval_required".into(), content)
        }
        EventBody::UserMessage { text, images } => {
            let mut content = Map::new();
            if include_content {
                content.insert("text".into(), Value::String(text));
                if !images.is_empty() {
                    content.insert("images".into(), picture_summaries(&images));
                }
            }
            ("user_message".into(), content)
        }
        body => {
            let Value::Object(mut content) = serde_json::to_value(body)? else {
                anyhow::bail!("event body must be an object");
            };
            let event_name = match content.remove("event") {
                Some(Value::String(name)) => name,
                _ => anyhow::bail!("event name must be a string"),
            };
            if let (Some(pictures), Some(Value::Object(result))) =
                (tool_pictures, content.get_mut("result"))
            {
                result.insert("images".into(), pictures);
            }
            (
                event_name,
                if include_content { content } else { Map::new() },
            )
        }
    };
    Ok(Observation {
        session_id: event.session_id,
        run_id: event.run_id,
        sequence: event.sequence.context("event is missing its sequence")?,
        event: event_name,
        content,
    })
}
