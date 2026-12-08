use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::{
    config::WorkflowPlan,
    store::workflows::{PreparedWorkflow, WorkflowRun},
    workspace::Workspace,
};

use super::{Engine, Options};

impl Engine {
    pub async fn load_supervisor_worker(&self, options: &Options, profile: &str) -> Result<Self> {
        Ok(self.build_worker(options, profile).await?.with_mcp_pool())
    }

    async fn build_worker(&self, options: &Options, profile: &str) -> Result<Self> {
        let options = Options {
            profile: Some(profile.to_owned()),
            agent: None,
            provider: None,
            model: None,
            discovered_context_window: None,
            policy: None,
            effort: None,
            tool_selection: Default::default(),
            skill_overrides: Default::default(),
            session_extensions: Default::default(),
            ..options.clone()
        };
        let worker = Self::build(
            self.config.clone(),
            self.store.clone(),
            &options,
            None,
            None,
        )
        .await
        .with_context(|| format!("load worker {profile:?}"))?;
        ensure!(
            worker.workspace == self.workspace
                && worker
                    .toolbox
                    .workspace()
                    .map(Workspace::identity)
                    .transpose()?
                    == self
                        .toolbox
                        .workspace()
                        .map(Workspace::identity)
                        .transpose()?,
            "select the same workspace for each worker"
        );
        Ok(worker)
    }

    pub async fn start_workflow(
        &self,
        options: &Options,
        id: Uuid,
        plan: WorkflowPlan,
        paused: bool,
    ) -> Result<WorkflowRun> {
        let prepared = self.prepare_workflow(options, plan).await?;
        self.store.admit_workflow(id, prepared, paused).await
    }

    pub(super) async fn prepare_workflow(
        &self,
        options: &Options,
        plan: WorkflowPlan,
    ) -> Result<PreparedWorkflow> {
        plan.validate_limits()?;
        let profiles: BTreeSet<_> = plan
            .tasks
            .iter()
            .filter(|task| task.skip.is_none())
            .filter_map(|task| task.profile.as_deref())
            .filter(|profile| *profile != self.profile)
            .collect();
        let mut workers = BTreeMap::new();
        for profile in profiles {
            let mut worker = self.build_worker(options, profile).await?;
            worker.refresh_mcp(false).await;
            workers.insert(profile, worker);
        }
        let mut environments = BTreeMap::new();
        let tasks: BTreeMap<_, _> = plan
            .tasks
            .iter()
            .map(|task| (task.key.as_str(), task))
            .collect();
        for task in plan.tasks.iter().filter(|task| task.skip.is_none()) {
            let engine = task
                .profile
                .as_deref()
                .and_then(|profile| workers.get(profile))
                .unwrap_or(self);
            task.goal
                .validate()
                .with_context(|| format!("task {:?}", task.key))?;
            engine
                .validate_goal_environment(&task.goal)
                .await
                .with_context(|| format!("admit task {:?}", task.key))?;
            let mut paths: Vec<_> = task
                .outputs
                .values()
                .map(|output| output.path.as_path())
                .collect();
            for input in task.inputs.values() {
                let producer = tasks
                    .get(input.task.as_str())
                    .context("unknown workflow artifact producer")?;
                let output = producer
                    .outputs
                    .get(&input.output)
                    .context("unknown workflow artifact output")?;
                paths.push(output.path.as_path());
            }
            engine
                .validate_artifact_paths(paths)
                .with_context(|| format!("admit artifacts for task {:?}", task.key))?;
            if !environments.contains_key(&engine.profile) {
                environments.insert(engine.profile.clone(), engine.goal_environment()?);
            }
        }
        Ok(PreparedWorkflow {
            primary: self.profile.clone(),
            workspace: self.workspace.clone(),
            plan,
            environments,
        })
    }
}
