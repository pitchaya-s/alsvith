use std::{
    collections::hash_map::RandomState,
    hash::{BuildHasher, Hash, Hasher},
};

use crate::{Call, ToolResult};

use super::RunOutcome;

pub(super) struct RepetitionGuard {
    limit: usize,
    cycle_length: usize,
    hash: RandomState,
    completed: Vec<Batch>,
}

#[derive(PartialEq, Eq)]
struct Batch {
    proposal: u64,
    results: u64,
}

impl RepetitionGuard {
    pub(super) fn new(limit: u32, cycle_length: u32) -> Self {
        Self {
            limit: limit as usize,
            cycle_length: cycle_length as usize,
            hash: RandomState::new(),
            completed: Vec::new(),
        }
    }

    pub(super) fn clear(&mut self) {
        self.completed.clear();
    }

    pub(super) fn check(&self, calls: &[Call]) -> Result<Option<u64>, RunOutcome> {
        if self.limit == 0 {
            return Ok(None);
        }
        let proposal = self.proposal(calls);
        for period in 1..=self.cycle_length {
            let repetitions = if period == 1 {
                self.limit
            } else {
                self.limit.max(2)
            };
            let Some(start) = self.completed.len().checked_sub(period * repetitions) else {
                break;
            };
            let (cycle, rest) = self.completed[start..].split_at(period);
            if cycle[0].proposal == proposal
                && (period == 1 || cycle.iter().any(|batch| batch.proposal != proposal))
                && rest.chunks_exact(period).all(|batch| batch == cycle)
            {
                let detail = if period == 1 {
                    format!(
                        "Stopped a tool loop after {repetitions} consecutive identical batches returned the same results"
                    )
                } else {
                    format!(
                        "Stopped a tool loop after {repetitions} repetitions of a {period}-step cycle returned the same results"
                    )
                };
                return Err(RunOutcome::Failed(detail));
            }
        }
        Ok(Some(proposal))
    }

    pub(super) fn restore(&mut self, calls: &[Call], receipts: &[ToolResult]) {
        if self.limit != 0 && !calls.is_empty() {
            self.record(Some(self.proposal(calls)), receipts);
        }
    }

    fn proposal(&self, calls: &[Call]) -> u64 {
        let mut hash = self.hash.build_hasher();
        calls.len().hash(&mut hash);
        for call in calls {
            (&call.name, &call.arguments).hash(&mut hash);
        }
        hash.finish()
    }

    pub(super) fn record(&mut self, proposal: Option<u64>, receipts: &[ToolResult]) {
        let Some(proposal) = proposal else {
            return;
        };
        let mut hash = self.hash.build_hasher();
        for receipt in receipts {
            (receipt.status, &receipt.source, &receipt.content).hash(&mut hash);
        }
        let results = hash.finish();
        self.completed.push(Batch { proposal, results });
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::Status;

    use super::*;

    #[test]
    fn changed_observations_reset_the_consecutive_count() {
        let calls = [Call {
            id: "sample".into(),
            name: "files_read".into(),
            arguments: json!({"path": "schedule.md"}),
            continuation: None,
        }];
        let read = |content: &str| ToolResult {
            call_id: calls[0].id.clone(),
            name: calls[0].name.clone(),
            status: Status::Completed,
            content: content.into(),
            source: Some("schedule.md".into()),
            images: Vec::new(),
        };
        let mut guard = RepetitionGuard::new(2, 4);
        for content in ["Draft", "Updated", "Updated"] {
            let proposal = guard.check(&calls).unwrap();
            guard.record(proposal, &[read(content)]);
        }
        assert!(matches!(guard.check(&calls), Err(RunOutcome::Failed(_))));
        assert_eq!(RepetitionGuard::new(0, 4).check(&calls).unwrap(), None);
    }

    #[test]
    fn cycles_require_distinct_proposals_and_unchanged_receipts() {
        let calls = |path: &str| {
            [Call {
                id: "sample".into(),
                name: "files_read".into(),
                arguments: json!({ "path": path }),
                continuation: None,
            }]
        };
        let mut guard = RepetitionGuard::new(2, 4);
        let mut consecutive_only = RepetitionGuard::new(2, 1);
        for (path, content) in [
            ("agenda.md", "Draft"),
            ("notes.md", "Tuesday"),
            ("agenda.md", "Updated"),
            ("notes.md", "Tuesday"),
            ("agenda.md", "Updated"),
        ] {
            let result = ToolResult {
                call_id: "sample".into(),
                name: "files_read".into(),
                status: Status::Completed,
                source: Some(path.into()),
                content: content.into(),
                images: Vec::new(),
            };
            for guard in [&mut guard, &mut consecutive_only] {
                let proposal = guard.check(&calls(path)).unwrap();
                guard.record(proposal, std::slice::from_ref(&result));
            }
        }
        assert!(matches!(
            guard.check(&calls("notes.md")),
            Err(RunOutcome::Failed(_))
        ));
        assert!(consecutive_only.check(&calls("notes.md")).is_ok());
    }
}
