use alsvith_core::{Goal, GoalStatus};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior};
use uuid::Uuid;

use crate::store::{
    Store,
    workflows::{
        artifacts::{self, CapturedOutput, OutputDeclaration},
        branches,
    },
};

use super::{
    advance::pending_effect,
    load, load_optional,
    report::{self, CommittedReport},
    save, verify_note,
};

pub(crate) struct VerificationPlan {
    pub goal: Goal,
    pub scope: String,
    pub outputs: Vec<OutputDeclaration>,
    pub revision: u32,
    pub acceptance: Result<()>,
    pub report: Result<Option<CommittedReport>>,
}

pub(crate) enum Verification {
    Passed(VerificationEvidence),
    NeedsWork(String),
}

#[derive(Default)]
pub(crate) struct VerificationEvidence {
    pub checks: Vec<String>,
    pub outputs: Vec<CapturedOutput>,
}

impl Store {
    pub async fn goal_requires_verified_acceptance(&self, id: Uuid) -> Result<bool> {
        self.read(move |db| requires_verified_acceptance(db, &load(db, id)?.view))
            .await
    }

    pub(crate) async fn verification_plan(&self, id: Uuid) -> Result<Option<VerificationPlan>> {
        self.read(move |db| {
            let Some(goal) = load_optional(db, id)? else {
                return Ok(None);
            };
            let key = id.to_string();
            let report = if goal.view.spec.report_checks.is_empty() {
                Ok(None)
            } else {
                report::latest_committed(db, id)
            };
            Ok(Some(VerificationPlan {
                acceptance: ensure_can_complete(db, &goal.view),
                goal: goal.view,
                scope: goal.scope,
                outputs: artifacts::outputs(db, &key)?,
                revision: revision(db, &key)?,
                report,
            }))
        })
        .await
    }

    pub(crate) async fn settle_goal_verification(
        &self,
        id: Uuid,
        expected_revision: u32,
        verdict: Result<Verification>,
    ) -> Result<()> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let Some(mut goal) = load_optional(&tx, id)?.map(|goal| goal.view) else {
                return Ok(());
            };
            let key = id.to_string();
            if goal.status != GoalStatus::AwaitingVerification
                || goal.workflow_paused
                || goal.waiting_on_prerequisites()
                || revision(&tx, &key)? != expected_revision
            {
                return Ok(());
            }
            let detail = match verdict {
                Ok(Verification::Passed(evidence)) => {
                    ensure_can_complete(&tx, &goal)?;
                    artifacts::publish(&tx, &key, &evidence.outputs)?;
                    goal.status = GoalStatus::Completed;
                    let heading = verification_heading(&goal);
                    evidence.record(heading)
                }
                Ok(Verification::NeedsWork(detail)) => {
                    goal.status = GoalStatus::Active;
                    goal.progress = Some(format!(
                        "{}\n\nVerification needs more work\n{detail}",
                        goal.progress.as_deref().unwrap_or_default(),
                    ));
                    detail
                }
                Err(error) => {
                    goal.status = GoalStatus::Blocked;
                    format!("Verification blocked · {error:#}")
                }
            };
            save(&tx, &mut goal, None, &detail)?;
            tx.commit()?;
            Ok(())
        })
        .await
    }

    pub(crate) async fn accept_verified_goal(
        &self,
        id: Uuid,
        expected_revision: u32,
        note: String,
        evidence: VerificationEvidence,
    ) -> Result<Goal> {
        verify_note(&note)?;
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = id.to_string();
            let mut goal = load(&tx, id)?.view;
            ensure!(
                revision(&tx, &key)? == expected_revision,
                "goal changed during verification. Review it and retry acceptance"
            );
            ensure_can_complete(&tx, &goal)?;
            artifacts::publish(&tx, &key, &evidence.outputs)?;
            goal.status = GoalStatus::Completed;
            let detail = evidence.record(format!("Accepted by user\n{note}"));
            save(&tx, &mut goal, None, &detail)?;
            tx.commit()?;
            Ok(goal)
        })
        .await
    }
}

pub(super) fn requires_verified_acceptance(db: &Connection, goal: &Goal) -> Result<bool> {
    Ok(!goal.spec.report_checks.is_empty() || artifacts::has_outputs(db, &goal.id.to_string())?)
}

pub(super) fn ensure_can_complete(db: &Connection, goal: &Goal) -> Result<()> {
    ensure!(
        !goal.status.is_terminal() && goal.current_request.is_none(),
        "settle the current goal turn before completing"
    );
    ensure!(
        !goal.waiting_on_prerequisites(),
        "complete the unfinished prerequisites before accepting this goal"
    );
    if goal.workflow.is_some() {
        branches::ensure_match(db, goal.id)?;
    }
    ensure!(
        pending_effect(db, &goal.id.to_string())?.is_none(),
        "acknowledge uncertain effects before accepting this goal"
    );
    Ok(())
}

fn verification_heading(goal: &Goal) -> String {
    match (goal.spec.checks.len(), goal.spec.report_checks.len()) {
        (0, report) => format!("Verified {report} report checks"),
        (file, 0) => format!("Verified {file} workspace file checks"),
        (file, report) => {
            format!("Verified {file} workspace file checks and {report} report checks")
        }
    }
}

impl VerificationEvidence {
    fn record(self, mut detail: String) -> String {
        use std::fmt::Write;
        for check in self.checks {
            let _ = write!(detail, "\n{check}");
        }
        for output in self.outputs {
            let _ = write!(
                detail,
                "\nPublished {} · {} bytes · SHA-256 {}",
                output.name,
                output.bytes.len(),
                output.sha256,
            );
        }
        detail
    }
}

fn revision(db: &Connection, goal: &str) -> Result<u32> {
    db.query_row(
        "SELECT coalesce(max(sequence), 0) FROM goal_history WHERE goal_id = ?1",
        [goal],
        |row| row.get(0),
    )
    .context("read goal verification revision")
}
