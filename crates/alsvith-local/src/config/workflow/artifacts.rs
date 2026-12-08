use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use alsvith_core::is_workspace_relative;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{TaskCondition, WorkflowGraph, WorkflowTask, inputs, validate_id};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Text,
    Markdown,
    Json,
    Binary,
}

impl ArtifactKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Binary => "binary",
        }
    }

    pub(crate) fn accepts_text(self) -> bool {
        self != Self::Binary
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactOutput {
    pub path: PathBuf,
    #[serde(rename = "type")]
    pub kind: ArtifactKind,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactInput {
    pub task: String,
    pub output: String,
}

impl WorkflowGraph {
    pub(super) fn dependencies(&self) -> Result<BTreeMap<&str, Vec<&str>>> {
        ensure!(
            (1..=64).contains(&self.tasks.len()),
            "a task graph needs 1 to 64 tasks"
        );
        let mut dependencies = BTreeMap::new();
        for (key, task) in &self.tasks {
            validate_id(key)?;
            let mut unique = BTreeSet::new();
            let mut after = Vec::new();
            for prerequisite in &task.after {
                ensure!(
                    self.tasks.contains_key(prerequisite),
                    "task {key:?} requires unknown task {prerequisite:?}"
                );
                ensure!(
                    unique.insert(prerequisite.as_str()),
                    "task {key:?} repeats prerequisite {prerequisite:?}"
                );
                after.push(prerequisite.as_str());
            }
            for (name, input) in &task.inputs {
                validate_id(name)?;
                let producer = self.tasks.get(&input.task).with_context(|| {
                    format!(
                        "input {key}.{name} refers to unknown producer {:?}",
                        input.task
                    )
                })?;
                let output = producer.outputs.get(&input.output).with_context(|| {
                    format!(
                        "input {key}.{name} refers to unknown output {}.{}",
                        input.task, input.output
                    )
                })?;
                ensure!(
                    output.kind.accepts_text(),
                    "input {key}.{name} needs a text, Markdown, or JSON output"
                );
                if unique.insert(input.task.as_str()) {
                    after.push(input.task.as_str());
                }
            }
            if let Some(condition) = task.when.as_ref().and_then(TaskCondition::artifact) {
                let source = &condition.artifact;
                let output = self
                    .tasks
                    .get(&source.task)
                    .and_then(|producer| producer.outputs.get(&source.output))
                    .with_context(|| {
                        format!(
                            "condition for task {key:?} refers to unknown output {}.{}",
                            source.task, source.output
                        )
                    })?;
                ensure!(
                    output.kind == ArtifactKind::Json,
                    "condition for task {key:?} needs a JSON output"
                );
                if unique.insert(source.task.as_str()) {
                    after.push(source.task.as_str());
                }
            }
            dependencies.insert(key.as_str(), after);
        }
        Ok(dependencies)
    }
}

impl WorkflowTask {
    pub(super) fn validate_artifacts(&self) -> Result<()> {
        ensure!(
            self.outputs.len() <= 8,
            "declare up to eight outputs per task"
        );
        ensure!(
            self.inputs.len() + self.goal.attachments.len() <= 8,
            "attach up to eight workflow inputs and workspace files per task"
        );
        for name in self.outputs.keys() {
            validate_id(name)?;
        }
        validate_output_paths(&self.outputs)
    }
}

pub(super) fn render_outputs<'a>(
    outputs: &BTreeMap<String, ArtifactOutput>,
    resolve: &impl Fn(&str) -> Result<Cow<'a, str>>,
) -> Result<BTreeMap<String, ArtifactOutput>> {
    outputs
        .iter()
        .map(|(name, output)| {
            let path = inputs::render(
                output
                    .path
                    .to_str()
                    .context("output paths need UTF-8 text")?,
                resolve,
            )?;
            Ok((
                name.clone(),
                ArtifactOutput {
                    path: path.into(),
                    kind: output.kind,
                },
            ))
        })
        .collect()
}

pub(super) fn validate_output_paths(outputs: &BTreeMap<String, ArtifactOutput>) -> Result<()> {
    let mut paths = BTreeSet::<&Path>::new();
    for (name, output) in outputs {
        let path = output.path.as_path();
        ensure!(
            is_workspace_relative(path),
            "output {name:?} needs a relative workspace path of up to 1024 bytes"
        );
        ensure!(
            paths.insert(path),
            "multiple outputs declare {}",
            path.display()
        );
    }
    Ok(())
}
