mod artifacts;
mod conditions;
mod inputs;

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use alsvith_core::{FileCheck, GoalSpec, MAX_GOAL_SECONDS, ReportCheck, Usd};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use super::{Profile, validate_id};
use crate::output::compile_schema;

pub use artifacts::{ArtifactInput, ArtifactKind, ArtifactOutput};
pub use conditions::{ArtifactCondition, TaskCondition};
pub use inputs::{Input, InputType, InputValue};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Workflow {
    Conversation(ConversationWorkflow),
    Graph(WorkflowGraph),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConversationWorkflow {
    pub steps: Vec<WorkflowStep>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowStep {
    pub prompt: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowGraph {
    pub description: Option<String>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Input>,
    #[serde(default)]
    pub limits: WorkflowLimits,
    pub tasks: BTreeMap<String, WorkflowTask>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowTask {
    pub profile: Option<String>,
    #[serde(default)]
    pub after: Vec<String>,
    pub when: Option<TaskCondition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, ArtifactInput>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, ArtifactOutput>,
    pub goal: GoalSpec,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkflowLimits {
    pub max_seconds: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<Usd>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct WorkflowPlan {
    pub name: String,
    pub description: Option<String>,
    pub inputs: BTreeMap<String, InputValue>,
    pub limits: WorkflowLimits,
    pub tasks: Vec<PlannedTask>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct PlannedTask {
    pub key: String,
    pub profile: Option<String>,
    pub after: Vec<String>,
    pub skip: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<ArtifactCondition>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, ArtifactInput>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, ArtifactOutput>,
    pub goal: GoalSpec,
}

impl Workflow {
    pub(super) fn validate(&self, profiles: &BTreeMap<String, Profile>) -> Result<()> {
        match self {
            Self::Conversation(workflow) => ensure!(
                (1..=16).contains(&workflow.steps.len())
                    && workflow.steps.iter().all(
                        |step| !step.prompt.trim().is_empty() && step.prompt.len() <= 32 * 1024
                    ),
                "a conversation workflow needs 1 to 16 bounded prompts"
            ),
            Self::Graph(workflow) => workflow.validate(profiles)?,
        }
        Ok(())
    }

    pub fn plan(&self, name: &str, supplied: &[String]) -> Result<WorkflowPlan> {
        match self {
            Self::Graph(workflow) => {
                workflow.plan(name, inputs::resolve(&workflow.inputs, supplied)?)
            }
            Self::Conversation(_) => {
                bail!("workflow {name:?} runs as a configured conversation command")
            }
        }
    }

    pub(super) fn plan_bound(
        &self,
        name: &str,
        supplied: &BTreeMap<String, InputValue>,
    ) -> Result<WorkflowPlan> {
        let Self::Graph(workflow) = self else {
            bail!("workflow {name:?} requires a task graph to run on a schedule");
        };
        workflow.plan(name, inputs::resolve_bound(&workflow.inputs, supplied)?)
    }
}

impl WorkflowGraph {
    fn validate(&self, profiles: &BTreeMap<String, Profile>) -> Result<()> {
        ensure!(
            self.inputs.len() <= 32,
            "a workflow supports up to 32 inputs"
        );
        for (name, input) in &self.inputs {
            validate_id(name)?;
            if let Some(default) = &input.default {
                input
                    .validate(default)
                    .with_context(|| format!("default for input {name:?}"))?;
            }
        }
        order(&self.dependencies()?)?;
        self.limits.validate()?;
        for (key, task) in &self.tasks {
            task.validate(profiles, &self.inputs)
                .with_context(|| format!("task {key:?}"))?;
        }
        Ok(())
    }

    fn plan(&self, name: &str, values: BTreeMap<String, InputValue>) -> Result<WorkflowPlan> {
        let resolve = |key: &str| {
            values
                .get(key)
                .map(InputValue::text)
                .with_context(|| format!("unknown workflow input {key:?}"))
        };
        let mut skipped = BTreeSet::new();
        let mut tasks = Vec::with_capacity(self.tasks.len());
        let dependencies = self.dependencies()?;
        for key in order(&dependencies)? {
            let task = &self.tasks[key];
            let after = &dependencies[key];
            let skip = task
                .when
                .as_ref()
                .and_then(|when| when.skip_reason(&values))
                .or_else(|| {
                    after
                        .iter()
                        .find(|task| skipped.contains(**task))
                        .map(|task| format!("Prerequisite {task:?} was skipped"))
                });
            if skip.is_some() {
                skipped.insert(key);
            }
            let goal = render_goal(&task.goal, &resolve)
                .with_context(|| format!("render task {key:?}"))?;
            goal.validate().with_context(|| format!("task {key:?}"))?;
            let outputs = artifacts::render_outputs(&task.outputs, &resolve)
                .with_context(|| format!("render outputs for task {key:?}"))?;
            artifacts::validate_output_paths(&outputs).with_context(|| format!("task {key:?}"))?;
            tasks.push(PlannedTask {
                key: key.into(),
                profile: task.profile.clone(),
                after: after.iter().map(|task| (*task).to_owned()).collect(),
                skip,
                when: task
                    .when
                    .as_ref()
                    .and_then(TaskCondition::artifact)
                    .cloned(),
                inputs: task.inputs.clone(),
                outputs,
                goal,
            });
        }
        let plan = WorkflowPlan {
            name: name.into(),
            description: self.description.clone(),
            inputs: values,
            limits: self.limits,
            tasks,
        };
        plan.validate_limits()?;
        Ok(plan)
    }
}

fn order<'a>(dependencies: &BTreeMap<&'a str, Vec<&'a str>>) -> Result<Vec<&'a str>> {
    let mut pending: BTreeSet<_> = dependencies.keys().copied().collect();
    let mut available = BTreeSet::new();
    let mut ordered = Vec::with_capacity(pending.len());
    while !pending.is_empty() {
        let next = pending
            .iter()
            .copied()
            .find(|key| dependencies[key].iter().all(|key| available.contains(key)))
            .with_context(|| {
                format!(
                    "task dependency cycle involves {}",
                    pending.iter().copied().collect::<Vec<_>>().join(", ")
                )
            })?;
        pending.remove(next);
        available.insert(next);
        ordered.push(next);
    }
    Ok(ordered)
}

impl WorkflowTask {
    fn validate(
        &self,
        profiles: &BTreeMap<String, Profile>,
        declarations: &BTreeMap<String, Input>,
    ) -> Result<()> {
        if let Some(profile) = &self.profile {
            ensure!(
                profiles.contains_key(profile),
                "unknown profile {profile:?}"
            );
        }
        if let Some(condition) = &self.when {
            condition.validate(declarations)?;
        }
        self.goal.validate()?;
        self.validate_artifacts()?;
        let validate_reference = |name: &str| {
            ensure!(
                declarations.contains_key(name),
                "unknown workflow input {name:?}"
            );
            Ok(Cow::Borrowed(""))
        };
        render_goal(&self.goal, &validate_reference)?;
        artifacts::render_outputs(&self.outputs, &validate_reference)?;
        for check in &self.goal.checks {
            if let FileCheck::JsonSchema { schema, .. } = check {
                compile_schema(schema)?;
            }
        }
        for check in &self.goal.report_checks {
            if let ReportCheck::JsonSchema { schema } = check {
                compile_schema(schema).context("validate report check schema")?;
            }
        }
        Ok(())
    }
}

fn render_goal<'a>(
    spec: &GoalSpec,
    resolve: &impl Fn(&str) -> Result<Cow<'a, str>>,
) -> Result<GoalSpec> {
    let mut spec = spec.clone();
    let render = |text: &str| inputs::render(text, resolve);
    let path = |path: &Path| -> Result<PathBuf> {
        Ok(render(path.to_str().context("workflow paths need UTF-8 text")?)?.into())
    };
    spec.objective = render(&spec.objective)?;
    spec.acceptance = render(&spec.acceptance)?;
    for attachment in &mut spec.attachments {
        *attachment = path(attachment)?;
    }
    for check in &mut spec.checks {
        match check {
            FileCheck::Contains {
                path: file,
                contains,
            } => {
                *file = path(file)?;
                *contains = render(contains)?;
            }
            FileCheck::Sha256 { path: file, .. } | FileCheck::JsonSchema { path: file, .. } => {
                *file = path(file)?
            }
        }
    }
    for check in &mut spec.report_checks {
        match check {
            ReportCheck::Contains { contains } => *contains = render(contains)?,
            ReportCheck::Equals { equals } => *equals = render(equals)?,
            ReportCheck::JsonSchema { .. } => {}
        }
    }
    Ok(spec)
}

impl WorkflowLimits {
    fn validate(self) -> Result<()> {
        ensure!(
            self.max_seconds
                .is_none_or(|limit| (1..=MAX_GOAL_SECONDS).contains(&limit)),
            "workflow duration must be 1 to {MAX_GOAL_SECONDS} seconds"
        );
        ensure!(
            self.total_tokens != Some(0),
            "workflow token limit must be positive"
        );
        Ok(())
    }
}

impl WorkflowPlan {
    pub(crate) fn validate_limits(&self) -> Result<()> {
        self.limits.validate()?;
        let mut active = self.tasks.iter().filter(|task| task.skip.is_none());
        if let Some(limit) = self.limits.total_tokens {
            let total = active.clone().try_fold(0u128, |total, task| {
                let cap = task
                    .goal
                    .total_tokens
                    .with_context(|| format!("task {:?} needs a token allotment", task.key))?;
                Ok::<_, anyhow::Error>(total + u128::from(cap))
            })?;
            ensure!(
                total <= u128::from(limit),
                "task allotments exceed the workflow token limit"
            );
        }
        if let Some(limit) = self.limits.cost_usd {
            let total = active.try_fold(0u128, |total, task| {
                let cap = task
                    .goal
                    .cost_usd
                    .with_context(|| format!("task {:?} needs a cost allotment", task.key))?;
                Ok::<_, anyhow::Error>(total + u128::from(cap.micros()))
            })?;
            ensure!(
                total <= u128::from(limit.micros()),
                "task allotments exceed the workflow cost limit"
            );
        }
        Ok(())
    }
}
