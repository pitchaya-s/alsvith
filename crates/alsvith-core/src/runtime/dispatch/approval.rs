use anyhow::{Result, ensure};
use tokio::time::Instant;
use uuid::Uuid;

use crate::{
    Action, Call, Decision, EventBody, Plan, Review, Rule, ToolResult,
    runtime::{Run, RunOutcome},
};

use super::journal::{declined_result, steered_result};

pub(super) enum Authorization {
    Granted,
    Rejected(ToolResult),
}

impl Run<'_> {
    pub(super) fn review_proposal(
        &self,
        call: &Call,
        id: Uuid,
        plan: &Plan,
        action: Option<&dyn Action>,
        rule: Rule,
    ) -> Option<Review> {
        rule.requires_review().then(|| Review {
            id,
            call_id: Some(call.id.clone()),
            tool: call.name.clone(),
            plan: plan.clone(),
            remember: action
                .and_then(|action| self.tools.approval_offer(action))
                .map(Box::new),
        })
    }

    pub(super) async fn authorize_call(
        &self,
        run: Uuid,
        call: &Call,
        review: Option<Review>,
        deadline: Instant,
    ) -> Result<Result<Authorization, RunOutcome>> {
        let Some(review) = review else {
            return Ok(Ok(Authorization::Granted));
        };
        let id = review.id;
        Ok(match self.review_action(run, review, deadline).await? {
            Ok(Some(Decision::Approve)) => Ok(Authorization::Granted),
            Ok(Some(Decision::Decline)) => Ok(Authorization::Rejected(declined_result(call))),
            Ok(None) => Ok(Authorization::Rejected(steered_result(call))),
            Ok(Some(Decision::Unavailable)) => Err(RunOutcome::Blocked(format!(
                "{} requires an interactive review ({id})",
                call.name
            ))),
            Err(stop) => Err(stop),
        })
    }

    async fn review_action(
        &self,
        run: Uuid,
        review: Review,
        deadline: Instant,
    ) -> Result<Result<Option<Decision>, RunOutcome>> {
        let id = review.id;
        let limits = self.limits();
        if review.remember.is_some() {
            if let Err(stop) = limits.validate_scope(deadline).await {
                return Ok(Err(stop));
            }
            let reused = match limits
                .while_running(deadline, self.journal.reuse_approval(run, &review))
                .await
            {
                Ok(result) => result?,
                Err(stop) => return Ok(Err(stop)),
            };
            if let Some(event) = reused {
                ensure!(
                    event.session_id == self.session_id
                        && event.run_id == run
                        && event.sequence.is_some()
                        && matches!(&event.body, EventBody::ApprovalReused { id, call_id, tool, .. }
                            if *id == review.id && Some(call_id) == review.call_id.as_ref() && tool == &review.tool),
                    "saved approval does not match the current proposal"
                );
                (self.emit)(event);
                return Ok(Ok(Some(Decision::Approve)));
            }
        }
        self.commit(
            run,
            EventBody::ApprovalRequired {
                review: review.clone(),
            },
        )
        .await?;
        let decision =
            match limits.validate_scope(deadline).await {
                Ok(()) => limits
                    .while_running(deadline, async {
                        tokio::select! {
                            biased;
                            correction = self.wait_for_correction(run) => correction.map(|()| None),
                            decision = self.reviewer.review(review) => Ok(Some(decision)),
                        }
                    })
                    .await,
                Err(stop) => Err(stop),
            };
        self.commit(
            run,
            EventBody::ApprovalResolved {
                id,
                approved: matches!(decision, Ok(Ok(Some(Decision::Approve)))),
            },
        )
        .await?;
        match decision {
            Ok(result) => result.map(Ok),
            Err(stop) => Ok(Err(stop)),
        }
    }
}
