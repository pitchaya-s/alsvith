use crate::session::{Scheduling, TurnReceipt};
use alsvith_core::Run;
use anyhow::Result;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::{Engine, RunSignals, TurnStart, with_queue_cancellation};
use crate::store::{RecoveryHistory, queue::OwnedQueue};

impl Engine {
    pub async fn recover_request(
        &self,
        session: Uuid,
        request: Uuid,
        signals: RunSignals,
    ) -> Result<TurnReceipt> {
        let owner = self.store.acquire_session(session)?;
        let queue = OwnedQueue {
            owner: &owner,
            profile: &self.profile,
            agent: self.agent_name(),
            scheduling: Scheduling::OnDemand,
        };
        let interrupted = queue.interrupted(request).await?;
        let recovery_history = interrupted.checkpoint.as_ref().and_then(|checkpoint| {
            Some(RecoveryHistory {
                before: checkpoint.active_start?,
                settled_intents: checkpoint.active.as_ref()?.settled_intents().collect(),
            })
        });
        let history = self.history_before(&owner, recovery_history).await?;
        let cancel = signals.cancel.clone();
        let outcome = with_queue_cancellation(
            &queue,
            request,
            cancel,
            self.execute_queued(
                &queue,
                interrupted.turn,
                history,
                signals,
                TurnStart::Interrupted(interrupted.checkpoint.map(Box::new)),
            ),
        )
        .await?;
        queue.settle(request, &outcome).await
    }

    pub(super) fn recovery_key(&self, run: &Run<'_>, code_review: bool) -> Result<String> {
        let mut tools = run.tools.specifications();
        tools.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        for tool in &mut tools {
            tool.schema.sort_all_objects();
        }
        let catalog: Vec<_> = tools
            .iter()
            .map(|tool| (tool, run.tools.rule(&tool.name)))
            .collect();
        let mut servers: Vec<_> = self
            .toolbox
            .remote()
            .iter()
            .filter_map(|server| self.extensions.mcp.get_key_value(server.id()))
            .collect();
        servers.sort_unstable_by_key(|(id, _)| *id);
        let mut digest = Sha256::new();
        serde_json::to_writer(
            &mut digest,
            &(
                &self.scope,
                self.agent_name(),
                run.instructions,
                run.budget,
                run.planning,
                run.effort,
                run.context_window,
                &self.agent.context,
                &self.agent.delegation,
                &self.config.settings.workspace.exclude,
                catalog,
                servers,
            ),
        )?;
        let workspace_paths = &self.toolbox.policy().workspace_paths;
        if !workspace_paths.is_empty() {
            serde_json::to_writer(&mut digest, &("workspace path rules", workspace_paths))?;
        }
        if code_review && let Some(workspace) = self.toolbox.workspace() {
            serde_json::to_writer(&mut digest, &("Git review", workspace.project_revision()))?;
        }
        let tool_rules = &self.toolbox.policy().tool_rules;
        if !tool_rules.is_empty() {
            serde_json::to_writer(&mut digest, &("tool input rules", tool_rules))?;
        }
        if let Some(prices) = run.model.prices() {
            serde_json::to_writer(&mut digest, &prices)?;
        }
        let revisions = self.toolbox.lua_revisions();
        if !revisions.is_empty() {
            serde_json::to_writer(&mut digest, &revisions)?;
        }
        if self.toolbox.tool_admission().is_some() {
            let contracts = self.toolbox.mcp_revisions();
            if !contracts.is_empty() {
                serde_json::to_writer(&mut digest, &("mcp tool contracts", contracts))?;
            }
        }
        Ok(format!("{:x}", digest.finalize()))
    }
}
