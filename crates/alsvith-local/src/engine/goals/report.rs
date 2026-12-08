use alsvith_core::ReportCheck;
use anyhow::Result;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    output::compile_schema,
    store::goals::{CommittedReport, Verification, VerificationEvidence},
};

pub(super) fn verify(
    checks: &[ReportCheck],
    report: Option<CommittedReport>,
) -> Result<Verification> {
    let mut evidence = VerificationEvidence::default();
    if checks.is_empty() {
        return Ok(Verification::Passed(evidence));
    }
    let Some(report) = report else {
        return Ok(Verification::NeedsWork(
            "The latest goal turn needs a committed report".into(),
        ));
    };
    let mut document = None;
    let mut problems = Vec::new();
    for (index, check) in checks.iter().enumerate() {
        let problem = match check {
            ReportCheck::Contains { contains } => {
                (!report.text.contains(contains)).then_some("is missing its expected text")
            }
            ReportCheck::Equals { equals } => {
                (&report.text != equals).then_some("does not equal its expected text")
            }
            ReportCheck::JsonSchema { schema } => {
                match document.get_or_insert_with(|| serde_json::from_str::<Value>(&report.text)) {
                    Ok(value) if compile_schema(schema)?.is_valid(value) => None,
                    Ok(_) => Some("does not match its JSON Schema"),
                    Err(_) => Some("needs valid JSON"),
                }
            }
        };
        if let Some(problem) = problem {
            problems.push(format!("Report check {} {problem}", index + 1));
        }
    }
    if !problems.is_empty() {
        return Ok(Verification::NeedsWork(problems.join("\n")));
    }
    let digest = Sha256::digest(report.text.as_bytes());
    evidence.checks.push(format!(
        "Report request {} · SHA-256 {digest:x}",
        report.request
    ));
    Ok(Verification::Passed(evidence))
}
