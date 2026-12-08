use alsvith_core::{CompactionMode, CompactionOutcome, Compactor, EventSink};
use anyhow::{Result, ensure};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::Engine;

impl Engine {
    pub async fn compact_session(
        &self,
        session: Uuid,
        emit: EventSink,
        cancel: &CancellationToken,
    ) -> Result<CompactionOutcome> {
        let policy = &self.agent.context.compaction;
        ensure!(
            policy.mode == CompactionMode::Summarize,
            "this profile uses prune-only compaction"
        );
        let owner = self.store.acquire_session(session)?;
        let history = self.history(&owner).await?;
        owner.prepare_maintenance().await?;
        Compactor {
            session_id: session,
            model: self.model.as_ref(),
            tools: &self.toolbox,
            journal: &owner,
            emit: &emit,
            cancel,
            budget: self.agent.budgets,
            context_window: self.context_window,
        }
        .compact_history(history, policy)
        .await
    }
}
