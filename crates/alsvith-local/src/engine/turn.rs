mod authority;
mod execute;
mod recovery;
mod review;
mod sources;

use std::{future::Future, sync::Arc};

use alsvith_core::{CompactionMode, EventSink, Model, Reviewer, RunHistory, RunOutcome};
use anyhow::Result;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    output::JsonOutput,
    session::{PlanLink, RequestStatus, Scheduling, TurnReceipt},
    store::{
        SessionOwner, SessionPreset,
        queue::{Admission, OwnedQueue, PresetCheck, TurnCheckpoint},
    },
};

use super::{Engine, Invocation};
pub(super) use sources::MAX_SOURCE_BYTES;

pub struct RunSignals {
    pub reviewer: Arc<dyn Reviewer>,
    pub emit: EventSink,
    pub cancel: CancellationToken,
}

pub struct SubmissionResult {
    pub receipt: TurnReceipt,
    pub executed: bool,
}

enum TurnStart {
    New,
    Interrupted(Option<Box<TurnCheckpoint>>),
}

enum AdmissionPreset {
    Loaded,
    Checked {
        preset: Option<Box<SessionPreset>>,
        conversation_view: Option<Uuid>,
    },
    Saved,
}

impl Engine {
    pub async fn enqueue(
        &self,
        session: Uuid,
        resume: bool,
        request: Uuid,
        input: Invocation,
    ) -> Result<TurnReceipt> {
        self.admit_turn(session, resume, request, input, AdmissionPreset::Loaded)
            .await
    }

    /// Saves a request while the operator's observed preset and conversation view are current.
    pub async fn enqueue_checked(
        &self,
        session: Uuid,
        resume: bool,
        request: Uuid,
        input: Invocation,
        expected: Option<SessionPreset>,
        conversation_view: Option<Uuid>,
    ) -> Result<TurnReceipt> {
        let preset = AdmissionPreset::Checked {
            preset: expected.map(Box::new),
            conversation_view,
        };
        self.admit_turn(session, resume, request, input, preset)
            .await
    }

    pub(crate) async fn enqueue_from_control(
        &self,
        request: Uuid,
        resume: Option<Uuid>,
        input: Invocation,
    ) -> Result<TurnReceipt> {
        let resume = match (resume, input.plan) {
            (None, Some(link)) => Some(
                self.store
                    .plan(link.draft())
                    .await?
                    .summary
                    .target
                    .session_id,
            ),
            (other, _) => other,
        };
        self.admit_turn(
            resume.unwrap_or(request),
            resume.is_some(),
            request,
            input,
            AdmissionPreset::Saved,
        )
        .await
    }

    async fn admit_turn(
        &self,
        session: Uuid,
        resume: bool,
        request: Uuid,
        mut input: Invocation,
        preset: AdmissionPreset,
    ) -> Result<TurnReceipt> {
        input.delegation = self.delegation.clone();
        input.agent = Some(self.agent_name().to_owned());
        let mut policy = self.toolbox.policy().execution_rules();
        let inherit_preset = resume && matches!(preset, AdmissionPreset::Saved);
        let saved = if inherit_preset {
            self.store.session_preset(session).await?
        } else {
            None
        };
        if let Some(saved) = &saved {
            policy = policy.restricted_by(&self.policy_for_session(saved)?);
        }
        let code_review = input.code_review.is_some();
        if code_review {
            self.code_review_workspace(&policy)?;
            policy.restrict_to_code_review();
        }
        let servers = if input.planning.is_some() || code_review {
            Default::default()
        } else {
            self.admitted_mcp(&policy, saved.as_ref())?
        };
        let preset_check = match preset {
            AdmissionPreset::Loaded => PresetCheck::Unchecked,
            AdmissionPreset::Checked {
                preset,
                conversation_view,
            } => PresetCheck::Observed {
                preset,
                conversation_view,
            },
            AdmissionPreset::Saved => PresetCheck::Unchanged(saved.map(Box::new)),
        };
        if let Some(planning) = &mut input.planning {
            let settings = &self.config.settings.execution.planning;
            planning.public_fetch = settings.public_fetch;
            if !input.extra_instructions.is_empty() {
                input.extra_instructions.push_str("\n\n");
            }
            input.extra_instructions.push_str(&settings.instructions);
            if matches!(input.plan, Some(PlanLink::Revise(_)))
                && !settings.revision_instructions.is_empty()
            {
                input.extra_instructions.push_str("\n\n");
                input
                    .extra_instructions
                    .push_str(&settings.revision_instructions);
            }
        }
        if matches!(input.plan, Some(PlanLink::Apply(_))) {
            input
                .prompt
                .clone_from(&self.config.settings.execution.planning.apply_prompt);
        }
        let admission = if code_review {
            let mut toolbox = self.toolbox.clone();
            toolbox.restrict_to_code_review();
            toolbox.declared_tool_admission(&policy, None)
        } else {
            self.admit_tools(&policy, &servers, input.planning)?
        };
        input.tool_admission = Some(Box::new(admission));
        input.mcp_servers = Some(servers);
        input.approval_policy = Some(Box::new(policy));
        let effort = *input.effort.get_or_insert(self.effort);
        self.model.validate_effort(effort)?;
        JsonOutput::prepare(input.output_schema.clone()).await?;
        self.store
            .admit_turn(Admission {
                session,
                request,
                resume,
                scope: self.scope.clone(),
                preset: self.session_preset().clone(),
                preset_check,
                model: self.model.label().to_owned(),
                workspace: self.workspace.clone(),
                input,
                limit: self.config.settings.execution.queued_requests_per_session,
            })
            .await
    }

    pub async fn submit(
        &self,
        session: Uuid,
        resume: bool,
        request: Uuid,
        input: Invocation,
        signals: RunSignals,
    ) -> Result<SubmissionResult> {
        let receipt = self.enqueue(session, resume, request, input).await?;
        self.run_submission(receipt, signals).await
    }

    /// Runs a previously admitted request while it is eligible to run.
    pub async fn run_submission(
        &self,
        receipt: TurnReceipt,
        signals: RunSignals,
    ) -> Result<SubmissionResult> {
        if receipt.status != RequestStatus::Queued {
            return Ok(SubmissionResult {
                receipt,
                executed: false,
            });
        }
        let request = receipt.request_id;
        if let Some(receipt) = self
            .run_queued(receipt.session_id, Some(request), signals)
            .await?
        {
            return Ok(SubmissionResult {
                receipt,
                executed: true,
            });
        }
        let receipt = self.store.request(request).await?;
        Ok(SubmissionResult {
            receipt,
            executed: false,
        })
    }

    pub async fn queued_count(&self, session: Uuid) -> Result<u32> {
        self.store.queued_count(session).await
    }

    pub async fn run_queued(
        &self,
        session: Uuid,
        expected: Option<Uuid>,
        signals: RunSignals,
    ) -> Result<Option<TurnReceipt>> {
        self.run_admitted(session, expected, Scheduling::OnDemand, signals)
            .await
    }

    pub(crate) async fn run_background(
        &self,
        session: Uuid,
        request: Uuid,
        signals: RunSignals,
    ) -> Result<Option<TurnReceipt>> {
        self.run_admitted(session, Some(request), Scheduling::Background, signals)
            .await
    }

    async fn run_admitted(
        &self,
        session: Uuid,
        expected: Option<Uuid>,
        scheduling: Scheduling,
        signals: RunSignals,
    ) -> Result<Option<TurnReceipt>> {
        if signals.cancel.is_cancelled() {
            return Ok(None);
        }
        let Some(owner) = self.store.try_acquire_session(session)? else {
            return Ok(None);
        };
        if let (Scheduling::Background, Some(request)) = (scheduling, expected)
            && !self
                .store
                .background_request_available(session, request)
                .await?
        {
            return Ok(None);
        }
        let history = self.history(&owner).await?;
        let queue = OwnedQueue {
            owner: &owner,
            profile: &self.profile,
            agent: self.agent_name(),
            scheduling,
        };
        let Some(turn) = queue.claim(expected).await? else {
            return Ok(None);
        };
        let request = turn.request_id;
        let cancel = signals.cancel.clone();
        let outcome = with_queue_cancellation(
            &queue,
            request,
            cancel,
            self.execute_queued(&queue, turn, history, signals, TurnStart::New),
        )
        .await
        .unwrap_or_else(|error| RunOutcome::Failed(format!("{error:#}")));
        queue.settle(request, &outcome).await.map(Some)
    }

    pub(super) async fn history(&self, owner: &SessionOwner<'_>) -> Result<RunHistory> {
        self.history_before(owner, None).await
    }

    async fn history_before(
        &self,
        owner: &SessionOwner<'_>,
        recovery: Option<crate::store::RecoveryHistory>,
    ) -> Result<RunHistory> {
        owner
            .open_history(
                true,
                self.scope.clone(),
                self.model.label().to_owned(),
                self.workspace.clone(),
                self.agent.context.compaction.mode == CompactionMode::Summarize,
                recovery,
            )
            .await
    }
}

async fn with_queue_cancellation<T>(
    queue: &OwnedQueue<'_, '_>,
    request: Uuid,
    cancel: CancellationToken,
    execute: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::pin!(execute);
    tokio::select! {
        biased;
        _ = queue.wait_for_cancellation(request) => {
            cancel.cancel();
            execute.await
        }
        outcome = &mut execute => outcome,
    }
}
