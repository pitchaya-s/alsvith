use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use alsvith_core::{FileCheck, Goal, GoalSpec, GoalStatus, ReportCheck, Rule, Tools};
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    config::workflow::ArtifactKind,
    engine::turn::MAX_SOURCE_BYTES,
    output::compile_schema,
    store::{
        goals::{Verification, VerificationEvidence, VerificationPlan},
        workflows::artifacts::{CapturedOutput, OutputDeclaration},
    },
    workspace::{Version, Workspace},
};

use super::{Engine, report};

impl Engine {
    pub(super) fn validate_goal_attachments(&self, paths: &[PathBuf]) -> Result<()> {
        self.validate_goal_paths(
            paths.iter().map(PathBuf::as_path),
            "automatic goal attachments",
        )
    }

    pub(in crate::engine) fn validate_artifact_paths<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a Path>,
    ) -> Result<()> {
        self.validate_goal_paths(paths, "workflow artifacts")
    }

    fn validate_goal_paths<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a Path>,
        use_case: &str,
    ) -> Result<()> {
        let mut paths = paths.into_iter().peekable();
        if paths.peek().is_none() {
            return Ok(());
        }
        let workspace = self.goal_workspace(use_case)?;
        for path in paths {
            workspace
                .validate_path(path)
                .and_then(|()| workspace.require_automatic_read(path))
                .with_context(|| format!("validate {use_case} path {}", path.display()))?;
        }
        Ok(())
    }

    pub(super) async fn validate_goal_checks(&self, spec: &GoalSpec) -> Result<()> {
        if !spec.has_automatic_checks() {
            return Ok(());
        }
        let workspace = (!spec.checks.is_empty())
            .then(|| self.goal_workspace("automatic file checks").cloned())
            .transpose()?;
        let checks = spec.checks.clone();
        let report_checks = spec.report_checks.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(workspace) = workspace {
                for check in checks {
                    let path = check.path();
                    workspace
                        .validate_path(path)
                        .and_then(|()| workspace.require_automatic_read(path))
                        .with_context(|| format!("verify workspace path {}", path.display()))?;
                    if let FileCheck::JsonSchema { path, schema } = check {
                        compile_schema(&schema).with_context(|| {
                            format!("verify the JSON Schema for {}", path.display())
                        })?;
                    }
                }
            }
            for (index, check) in report_checks.iter().enumerate() {
                if let ReportCheck::JsonSchema { schema } = check {
                    compile_schema(schema).with_context(|| {
                        format!("verify the JSON Schema for report check {}", index + 1)
                    })?;
                }
            }
            Ok(())
        })
        .await?
    }

    pub(crate) async fn verify_goal(&self, id: Uuid) -> Result<()> {
        let Some(plan) = self.store.verification_plan(id).await? else {
            return Ok(());
        };
        if plan.goal.status != GoalStatus::AwaitingVerification
            || plan.goal.workflow_paused
            || !plan.goal.spec.has_automatic_checks()
            || plan.scope != self.scope
            || plan.goal.profile != self.profile
        {
            return Ok(());
        }
        let revision = plan.revision;
        let verdict = self.evaluate_goal_checks(plan).await;
        self.store
            .settle_goal_verification(id, revision, verdict)
            .await
    }

    pub async fn accept_verified_goal(&self, id: Uuid, note: String) -> Result<Goal> {
        let plan = self
            .store
            .verification_plan(id)
            .await?
            .context("unknown goal")?;
        ensure!(
            !plan.outputs.is_empty() || !plan.goal.spec.report_checks.is_empty(),
            "this goal has no report checks or declared workflow outputs"
        );
        ensure!(
            plan.scope == self.scope && plan.goal.profile == self.profile,
            "select the original goal connection, profile and workspace to verify acceptance"
        );
        let revision = plan.revision;
        match self.evaluate_goal_checks(plan).await? {
            Verification::Passed(evidence) => {
                self.store
                    .accept_verified_goal(id, revision, note, evidence)
                    .await
            }
            Verification::NeedsWork(detail) => bail!("goal needs verification\n{detail}"),
        }
    }

    pub(in crate::engine) fn goal_workspace(&self, use_case: &str) -> Result<&Workspace> {
        ensure!(
            self.workspace_shared && self.toolbox.policy().workspace_read == Rule::Allow,
            "{use_case} require a shared workspace and an allow policy for workspace reads"
        );
        self.toolbox
            .workspace()
            .with_context(|| format!("{use_case} need a workspace"))
    }

    async fn evaluate_goal_checks(&self, plan: VerificationPlan) -> Result<Verification> {
        plan.acceptance?;
        self.toolbox.validate_scope().await?;
        let spec = plan.goal.spec;
        let workspace = if spec.checks.is_empty() && plan.outputs.is_empty() {
            None
        } else {
            let use_case = if plan.outputs.is_empty() {
                "automatic file checks"
            } else {
                "workflow artifacts"
            };
            Some(self.goal_workspace(use_case)?.clone())
        };
        tokio::task::spawn_blocking(move || {
            let report = report::verify(&spec.report_checks, plan.report?)?;
            let Some(workspace) = workspace else {
                return Ok(report);
            };
            let files = verify_files(&workspace, &spec.checks, &plan.outputs)?;
            Ok(match (report, files) {
                (Verification::Passed(report), Verification::Passed(mut files)) => {
                    files.checks.extend(report.checks);
                    Verification::Passed(files)
                }
                (Verification::NeedsWork(report), Verification::NeedsWork(files)) => {
                    Verification::NeedsWork(format!("{report}\n{files}"))
                }
                (problem @ Verification::NeedsWork(_), _)
                | (_, problem @ Verification::NeedsWork(_)) => problem,
            })
        })
        .await?
    }
}

fn verify_files(
    workspace: &Workspace,
    checks: &[FileCheck],
    outputs: &[OutputDeclaration],
) -> Result<Verification> {
    let checked_paths: BTreeSet<_> = checks.iter().map(FileCheck::path).collect();
    let paths: BTreeSet<_> = checked_paths
        .iter()
        .copied()
        .chain(outputs.iter().map(|output| output.path.as_path()))
        .collect();
    let mut files = paths
        .into_iter()
        .map(|path| {
            let version = workspace
                .read_version_if_present(path)
                .with_context(|| format!("read {} for verification", path.display()))?;
            Ok((path, version))
        })
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut problems = Vec::new();
    for check in checks {
        let path = check.path();
        let problem = match &files[path] {
            Some(file) => mismatch(check, file)?,
            None => Some("is missing"),
        };
        if let Some(problem) = problem {
            problems.push(format!("{} {problem}", path.display()));
        }
    }
    for output in outputs {
        let path = output.path.as_path();
        let problem = files[path]
            .as_ref()
            .map_or(Some("is missing"), |file| output_problem(output, file));
        if let Some(problem) = problem {
            problems.push(format!(
                "Output {} · {} {problem}",
                output.name,
                path.display()
            ));
        }
    }
    if !problems.is_empty() {
        return Ok(Verification::NeedsWork(problems.join("\n")));
    }
    let checks = checked_paths
        .into_iter()
        .filter_map(|path| {
            files[path]
                .as_ref()
                .map(|file| format!("{} · SHA-256 {}", path.display(), file.sha256))
        })
        .collect();
    let outputs = outputs
        .iter()
        .map(|output| {
            let file = files
                .remove(output.path.as_path())
                .flatten()
                .context("verified workflow output is missing")?;
            Ok(CapturedOutput {
                name: output.name.clone(),
                sha256: file.sha256,
                bytes: file.bytes,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Verification::Passed(VerificationEvidence {
        checks,
        outputs,
    }))
}

fn output_problem(output: &OutputDeclaration, file: &Version) -> Option<&'static str> {
    if !output.kind.accepts_text() {
        return None;
    }
    if output.consumed && file.bytes.len() > MAX_SOURCE_BYTES {
        return Some("exceeds the 64 KiB limit for attached outputs");
    }
    if std::str::from_utf8(&file.bytes).is_err() || file.bytes.contains(&0) {
        return Some("needs UTF-8 text without NUL bytes");
    }
    if output.kind == ArtifactKind::Json && serde_json::from_slice::<Value>(&file.bytes).is_err() {
        return Some("needs valid JSON");
    }
    None
}

fn mismatch(check: &FileCheck, file: &Version) -> Result<Option<&'static str>> {
    let problem = match check {
        FileCheck::Contains { contains, .. } => match std::str::from_utf8(&file.bytes) {
            Ok(text) if text.contains(contains) => None,
            Ok(_) => Some("is missing its expected text"),
            Err(_) => Some("needs UTF-8 text"),
        },
        FileCheck::Sha256 { sha256, .. } => {
            (!file.sha256.eq_ignore_ascii_case(sha256)).then_some("has a different SHA-256 digest")
        }
        FileCheck::JsonSchema { schema, .. } => {
            match serde_json::from_slice::<Value>(&file.bytes) {
                Ok(value) if compile_schema(schema)?.is_valid(&value) => None,
                Ok(_) => Some("does not match its JSON Schema"),
                Err(_) => Some("needs valid JSON"),
            }
        }
    };
    Ok(problem)
}
