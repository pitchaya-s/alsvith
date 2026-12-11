use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use crate::session::RequestStatus;
use alsvith_core::{Action, ActionContext, ActionResult, Plan};
use async_trait::async_trait;
use uuid::Uuid;

use crate::{
    engine::{Invocation, RunSignals},
    store::JournalReviewer,
};

use super::PreparedDelegation;

pub(super) struct ChildSlots {
    used: AtomicU32,
    limit: u32,
}

impl ChildSlots {
    pub(super) fn new(limit: u32, used: u32) -> Self {
        Self {
            used: AtomicU32::new(used),
            limit,
        }
    }

    pub(super) fn remaining(&self) -> u32 {
        self.limit.saturating_sub(self.used.load(Ordering::Relaxed))
    }

    fn claim(&self) -> bool {
        self.used
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                (used < self.limit).then_some(used + 1)
            })
            .is_ok()
    }
}

pub(super) struct DelegateAction {
    prepared: PreparedDelegation,
    session: Uuid,
    task: String,
    plan: Plan,
    children: Arc<ChildSlots>,
}

impl DelegateAction {
    pub(super) fn new(
        prepared: PreparedDelegation,
        session: Uuid,
        task: String,
        plan: Plan,
        children: Arc<ChildSlots>,
    ) -> Self {
        Self {
            prepared,
            session,
            task,
            plan,
            children,
        }
    }
}

#[async_trait]
impl Action for DelegateAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        if !self.children.claim() {
            return ActionResult::Rejected("this turn has used its child allotment".into());
        }
        if cancel.is_cancelled() {
            return ActionResult::Rejected("the parent turn was cancelled".into());
        }
        let DelegateAction {
            prepared,
            session,
            task,
            ..
        } = *self;
        let child = match prepared.start().await {
            Ok(child) => child,
            Err(error) => return ActionResult::Uncertain(format!("child {session}: {error:#}")),
        };
        let signals = RunSignals {
            reviewer: Arc::new(JournalReviewer::new(child.store.clone(), session, |_| {})),
            emit: Arc::new(|_| {}),
            cancel,
        };
        let started = child
            .submit(
                session,
                false,
                session,
                Invocation {
                    prompt: task,
                    ..Invocation::default()
                },
                signals,
            )
            .await;
        let receipt = match started {
            Ok(child) => child.receipt,
            Err(error) => return ActionResult::Uncertain(format!("child {session}: {error:#}")),
        };
        match receipt.status {
            RequestStatus::Completed => match child.store.completed_child_response(receipt).await {
                Ok(answer) => ActionResult::Completed {
                    source: answer.source(),
                    content: answer.text,
                    images: Vec::new(),
                },
                Err(error) => ActionResult::Uncertain(format!("read child {session}: {error:#}")),
            },
            RequestStatus::Queued => match child.store.cancel_queued(session).await {
                Ok(_) => ActionResult::Rejected(format!(
                    "child {session} was cancelled before execution"
                )),
                Err(error) => ActionResult::Uncertain(format!("child {session}: {error:#}")),
            },
            RequestStatus::Running
            | RequestStatus::NeedsReconciliation
            | RequestStatus::Interrupted => {
                ActionResult::Uncertain(format!("child {session} requires inspection"))
            }
            status => ActionResult::Rejected(format!(
                "child {session} {}{}",
                status.as_str(),
                receipt
                    .detail
                    .map_or_else(String::new, |detail| format!(" · {detail}")),
            )),
        }
    }
}
