mod authority;
mod report;
mod verification;

use alsvith_core::{Goal, GoalSchedule, GoalSpec, Model, Tools, Usage};
use anyhow::{Result, ensure};
use uuid::Uuid;

use crate::store::goals::GoalEnvironment;

use super::Engine;

impl Engine {
    pub async fn start_goal(&self, spec: GoalSpec, schedule: GoalSchedule) -> Result<Goal> {
        spec.validate()?;
        self.validate_goal_environment(&spec).await?;
        self.store
            .create_goal(spec, schedule, self.goal_environment()?)
            .await
    }

    pub async fn assign_goal(&self, id: Uuid) -> Result<Goal> {
        let goal = self.store.goal(id).await?;
        self.validate_goal_environment(&goal.spec).await?;
        let artifacts = self.store.goal_artifact_paths(id).await?;
        self.validate_artifact_paths(artifacts.iter().map(|path| path.as_path()))?;
        self.store.assign_goal(id, self.goal_environment()?).await
    }

    pub(super) async fn validate_goal_environment(&self, spec: &GoalSpec) -> Result<()> {
        self.toolbox.validate_scope().await?;
        self.validate_goal_checks(spec).await?;
        self.validate_goal_attachments(&spec.attachments)?;
        ensure!(
            spec.cost_usd.is_none() || self.model.unpriced().is_none(),
            "a goal cost limit requires pricing for the selected model and its fallbacks"
        );
        Ok(())
    }

    pub(crate) fn goal_environment(&self) -> Result<GoalEnvironment> {
        let (authority, local_catalog, catalog) = self.goal_grant()?;
        Ok(GoalEnvironment {
            scope: self.scope.clone(),
            profile: self.profile.clone(),
            authority,
            local_catalog,
            catalog: Some(catalog),
            model: self.model.label().into(),
            workspace: self.workspace.clone(),
            effort: self.effort,
            budget: self.agent.budgets,
            preset: Some(self.session_preset().clone()),
            minimum_output_cost: self.model.prices().map(|prices| {
                prices.cost(&Usage {
                    input_tokens: 0,
                    output_tokens: u64::from(self.agent.budgets.output_tokens),
                    cache_read_tokens: 0,
                    cache_write_tokens: 0,
                })
            }),
        })
    }
}
