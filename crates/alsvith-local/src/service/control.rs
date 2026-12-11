use std::sync::Arc;

use crate::session::{PlanLink, Scheduling};
use alsvith_core::Model;
use alsvith_protocol::{Command, Recipient, Reply, Submission};
use anyhow::{Result, ensure};
use uuid::Uuid;

use crate::engine::{Engine, Invocation};

use super::{Observations, SessionService, project};

pub enum ControlResponse {
    Reply(Reply),
    Events(Observations),
}

pub struct ControlService {
    engine: Arc<Engine>,
    sessions: SessionService,
    recipient: Recipient,
}

impl ControlService {
    pub fn new(engine: Arc<Engine>) -> Self {
        let recipient = Recipient {
            instance: Uuid::new_v4(),
            profile: engine.profile.clone(),
            model: engine.model.label().into(),
            workspace: engine.workspace.clone(),
            workspace_shared: engine.workspace_shared,
        };
        Self {
            sessions: SessionService::new(engine.store.clone()),
            engine,
            recipient,
        }
    }

    pub async fn handle(&self, command: Command) -> Result<ControlResponse> {
        let reply = match command {
            Command::Describe => Reply::Recipient(self.recipient.clone()),
            Command::Submit { submission } => self.submit(submission).await?,
            Command::Status { request } => Reply::Receipt(self.sessions.status(request).await?),
            Command::Cancel { request } => Reply::Receipt(self.sessions.cancel(request).await?),
            Command::Pause { request, paused } => Reply::Receipt(project::receipt(
                self.engine
                    .store
                    .set_request_paused(request, paused)
                    .await?,
            )),
            Command::Activity { session } => {
                Reply::Activity(self.sessions.activity(session).await?)
            }
            Command::ListReviews { session } => {
                Reply::Reviews(self.sessions.list_reviews(session).await?)
            }
            Command::ShowReview { id } => Reply::Review(self.sessions.review(id).await?),
            Command::DecideReview {
                id,
                approved,
                remember,
            } => Reply::Review(self.sessions.decide_review(id, approved, remember).await?),
            Command::ListApprovalGrants { session } => {
                Reply::ApprovalGrants(self.sessions.approval_grants(session).await?)
            }
            Command::RevokeApprovalGrant { id } => {
                Reply::ApprovalGrant(self.sessions.revoke_approval_grant(id).await?)
            }
            Command::ListQuestions { session } => {
                Reply::Questions(self.sessions.list_questions(session).await?)
            }
            Command::ShowQuestion { id } => Reply::Question(self.sessions.question(id).await?),
            Command::ReplyToQuestion { id, reply } => Reply::Question(
                self.sessions
                    .answer_question(id, serde_json::from_value(reply)?)
                    .await?,
            ),
            Command::ListPlans { session } => {
                Reply::Plans(self.sessions.list_plans(session).await?)
            }
            Command::ShowPlan { id } => Reply::Plan(self.sessions.plan(id).await?),
            Command::DiscardPlan { id } => Reply::Plan(self.sessions.discard_plan(id).await?),
            Command::Watch { watch } => {
                return Ok(ControlResponse::Events(self.sessions.watch(watch).await?));
            }
        };
        Ok(ControlResponse::Reply(reply))
    }

    async fn submit(&self, submission: Submission) -> Result<Reply> {
        ensure!(
            submission.recipient == self.recipient,
            "the supervisor's recipient changed. Inspect the current selection before submitting"
        );
        let receipt = self
            .engine
            .enqueue_from_control(
                submission.request,
                submission.resume,
                Invocation {
                    prompt: submission.prompt,
                    attachments: submission.attachments,
                    output_schema: submission.output_schema,
                    steer_run: submission.steer_run,
                    planning: submission.planning.then(alsvith_core::Planning::default),
                    plan: submission.source_plan.map(|id| {
                        if submission.planning {
                            PlanLink::Revise(id)
                        } else {
                            PlanLink::Apply(id)
                        }
                    }),
                    code_review: submission.code_review.map(|target| *target),
                    scheduling: Scheduling::Background,
                    ..Invocation::default()
                },
            )
            .await?;
        Ok(Reply::Receipt(project::receipt(receipt)))
    }
}
