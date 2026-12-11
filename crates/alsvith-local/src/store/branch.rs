mod lineage;

use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    ForkDraft, ForkPoint, Store,
    events::{record_inherited_restorations, restored_edits},
    session_exists,
    transcript::{SettledTurn, fork_draft, save_fork_draft, settled_turns},
};
pub use lineage::BranchNode;

enum Boundary {
    Through(Option<i64>),
    Before(i64),
}

// Keep ancestry available after deletion of the source.
impl Store {
    /// Creates a new session from the source's settled turns, preserving its destination scope.
    ///
    /// `through` selects a settled turn's `RunFinished` sequence. With `None`, the latest
    /// settled turn is selected. The source and destination must both be idle, and at
    /// least one settled turn must exist. Interrupted or uncertain turns are omitted.
    /// Inherited events keep their sequences and run IDs as historical records.
    pub async fn branch(
        &self,
        source: Uuid,
        destination: Uuid,
        through: Option<i64>,
    ) -> Result<()> {
        self.copy_branch(source, destination, Boundary::Through(through))
            .await?;
        Ok(())
    }

    /// Lists settled user messages that can anchor an earlier branch, newest first.
    pub async fn fork_points(&self, source: Uuid) -> Result<Vec<ForkPoint>> {
        self.read(move |database| {
            ensure!(
                session_exists(database, source)?,
                "session {source} does not exist"
            );
            Ok(settled_turns(database, source, None)?
                .into_iter()
                .rev()
                .map(|turn| turn.point)
                .collect())
        })
        .await
    }

    /// Forks before a settled user message, returning its editable input when available.
    pub async fn fork_turn(
        &self,
        source: Uuid,
        destination: Uuid,
        before: i64,
    ) -> Result<ForkDraft> {
        self.copy_branch(source, destination, Boundary::Before(before))
            .await?
            .context("fork did not return its source turn")
    }

    async fn copy_branch(
        &self,
        source: Uuid,
        destination: Uuid,
        boundary: Boundary,
    ) -> Result<Option<ForkDraft>> {
        ensure!(
            source != destination,
            "branch destination must differ from its source"
        );
        let store = self.clone();
        self.write(move |database| {
            let _source_lease = store.lock(source)?;
            let _destination_lease = store.lock(destination)?;
            let transaction = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            ensure!(session_exists(&transaction, source)?, "session {source} does not exist");
            ensure!(
                !session_exists(&transaction, destination)?,
                "session {destination} already exists"
            );

            let mut turns = match boundary {
                Boundary::Through(through) => settled_turns(&transaction, source, through)?,
                Boundary::Before(_) => settled_turns(&transaction, source, None)?,
            };
            let draft = match boundary {
                Boundary::Through(Some(sequence)) => {
                    ensure!(turns.last().is_some_and(|turn| turn.end == sequence),
                        "sequence {sequence} does not finish a settled user turn in session {source}");
                    None
                }
                Boundary::Through(None) => {
                    ensure!(!turns.is_empty(), "session {source} has no settled user turns");
                    None
                }
                Boundary::Before(sequence) => {
                    let index = turns.iter().position(|turn| turn.point.sequence == sequence)
                        .with_context(|| format!("sequence {sequence} is not a settled user message in session {source}"))?;
                    let draft = fork_draft(&transaction, &source.to_string(), &turns[index])?;
                    turns.truncate(index);
                    Some(draft)
                }
            };
            let inherited = turns.last().map(|turn| turn.end);
            let source_key = source.to_string();
            let destination_key = destination.to_string();
            transaction.execute(
                "INSERT INTO sessions (id, scope, model, workspace, parent_session_id, parent_sequence)
                 SELECT ?1, scope, model, workspace, id, ?3 FROM sessions WHERE id = ?2",
                params![destination_key, source_key, inherited],
            )?;
            transaction.execute(
                "INSERT INTO session_presets (session_id, preset)
                 SELECT ?1, preset FROM session_presets WHERE session_id = ?2",
                params![destination_key, source_key],
            )?;
            super::organization::inherit(&transaction, &source_key, &destination_key)?;
            if let Some(through) = inherited {
                super::bundle::inherit_origin(&transaction, &source_key, &destination_key, through)?;
            }
            copy_turns(&transaction, &source_key, &destination_key, &turns)?;
            let restored = copied_restorations(&transaction, source, &destination_key)?;
            record_inherited_restorations(&transaction, destination, restored)?;
            transaction.commit()?;
            Ok(draft)
        })
        .await
    }
}

fn copy_turns(
    database: &Connection,
    source: &str,
    destination: &str,
    turns: &[SettledTurn],
) -> Result<()> {
    // Historical copying creates no new effects. The branch rebuilds its own context
    // from the settled turns because a checkpoint can reference a discarded turn.
    // Restoration state is inherited separately, scoped to the copied tool receipts.
    let mut copy = database.prepare(
        "INSERT INTO events (session_id, seq, body)
         SELECT ?1, seq, json_set(body, '$.session_id', ?1) FROM events
         WHERE session_id = ?2 AND seq BETWEEN ?3 AND ?4
         AND json_extract(body, '$.event') NOT IN (
             'context_compaction_started', 'context_checkpoint', 'context_compaction_failed',
             'workspace_rewound', 'workspace_redone', 'workspace_restorations_inherited'
         ) AND NOT (json_extract(body, '$.event') = 'effect_acknowledged'
                    AND coalesce(json_extract(body, '$.restored'), 0) = 1)",
    )?;
    let mut index = database.prepare(
        "INSERT INTO session_search (session_id, sequence, text)
         SELECT ?1, seq, coalesce(json_extract(body, '$.text'), json_extract(body, '$.response.text'))
         FROM events WHERE session_id = ?1 AND seq BETWEEN ?2 AND ?3 AND (
             json_extract(body, '$.event') IN ('user_message', 'user_steering')
             OR (json_extract(body, '$.event') = 'model_finished'
                 AND json_extract(body, '$.response.text') <> '')
         )",
    )?;
    for turn in turns {
        copy.execute(params![destination, source, turn.start, turn.end])?;
        index.execute(params![destination, turn.start, turn.end])?;
        save_fork_draft(
            database,
            destination,
            turn.point.sequence,
            &fork_draft(database, source, turn)?,
        )?;
    }
    Ok(())
}

fn copied_restorations(
    database: &Connection,
    source: Uuid,
    destination: &str,
) -> Result<Vec<Uuid>> {
    let restored = restored_edits(database, source, 0)?;
    if restored.is_empty() {
        return Ok(Vec::new());
    }
    let ids = serde_json::to_string(&restored)?;
    let mut query = database.prepare(
        "SELECT DISTINCT json_extract(body, '$.id') FROM events
         WHERE session_id = ?1 AND json_extract(body, '$.event') = 'tool_started'
           AND json_extract(body, '$.plan.effect') = 'workspace_edit'
           AND json_extract(body, '$.id') IN (SELECT value FROM json_each(?2))",
    )?;
    let mut rows = query.query(params![destination, ids])?;
    let mut retained = Vec::new();
    while let Some(row) = rows.next()? {
        retained.push(Uuid::parse_str(row.get_ref(0)?.as_str()?)?);
    }
    Ok(retained)
}

#[cfg(test)]
mod tests {
    use alsvith_core::{
        Call, Completion, ContextUsage, Effect, Event, EventBody, Journal, Message, Plan, Review,
        Status, ToolResult,
    };
    use serde_json::json;
    use tempfile::tempdir;

    use super::*;

    const SOURCE: Uuid = Uuid::from_u128(1);
    const BRANCH: Uuid = Uuid::from_u128(2);
    const LATEST: Uuid = Uuid::from_u128(3);
    const SCOPE: &str = "provider:workspace=fixture";
    const WORKSPACE: &str = "/workspace/fixture";

    async fn create_source(store: &Store) {
        store
            .acquire_session(SOURCE)
            .unwrap()
            .open(
                false,
                SCOPE.into(),
                "fixture-model".into(),
                Some(WORKSPACE.into()),
            )
            .await
            .unwrap();
    }

    async fn log(store: &Store, run: u128, bodies: impl IntoIterator<Item = EventBody>) -> i64 {
        let owner = store.acquire_session(SOURCE).unwrap();
        let mut last_sequence = 0;
        for body in bodies {
            last_sequence = owner
                .append(&Event {
                    session_id: SOURCE,
                    run_id: Uuid::from_u128(run),
                    sequence: None,
                    body,
                })
                .await
                .unwrap();
        }
        last_sequence
    }

    async fn resume(
        store: &Store,
        session: Uuid,
        scope: &str,
        workspace: &str,
    ) -> Result<Vec<Message>> {
        store
            .acquire_session(session)?
            .open(
                true,
                scope.into(),
                "fixture-model".into(),
                Some(workspace.into()),
            )
            .await
    }

    fn user(text: &str) -> EventBody {
        EventBody::UserMessage {
            text: text.into(),
            images: Vec::new(),
        }
    }

    fn model(text: &str, calls: Vec<Call>) -> EventBody {
        EventBody::ModelFinished {
            response: Completion {
                text: text.into(),
                calls,
                ..Completion::default()
            },
            reasoning_summary: String::new(),
        }
    }

    fn tool(name: &str) -> Call {
        Call {
            id: format!("{name}-call"),
            name: name.into(),
            arguments: json!({}),
            continuation: None,
        }
    }

    fn result(id: Option<Uuid>, call: &Call, status: Status) -> EventBody {
        EventBody::ToolFinished {
            id,
            result: ToolResult {
                call_id: call.id.clone(),
                name: call.name.clone(),
                status,
                content: "recorded output".into(),
                source: None,
                images: Vec::new(),
            },
        }
    }

    fn finished(outcome: &str) -> EventBody {
        EventBody::RunFinished {
            outcome: outcome.into(),
            detail: None,
            structured_output: None,
        }
    }

    fn integration_plan() -> Plan {
        Plan {
            effect: Effect::Integration,
            target: "fixture".into(),
            preview: "fixture".into(),
        }
    }

    #[tokio::test]
    async fn branch_preserves_scope_history_search_and_ancestry() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("state");
        let store = Store::open(&path).unwrap();
        create_source(&store).await;
        let action = Uuid::from_u128(80);
        let remote = tool("remote");
        let denied = tool("declined");
        let first_turn = log(
            &store,
            10,
            [
                EventBody::RunStarted {
                    model: "fixture-model".into(),
                    planning: false,
                    recovery: None,
                },
                user("Intro\nTitle continuation"),
                EventBody::ModelStarted {
                    step: 1,
                    context: Some(ContextUsage {
                        estimated_input_tokens: 15,
                        window: 2048,
                        reserved_output: 512,
                        excerpted_tool_results: 0,
                        checkpoint_through_sequence: None,
                    }),
                },
                model("", vec![remote.clone(), denied.clone()]),
                EventBody::ApprovalRequired {
                    review: Review {
                        id: action,
                        call_id: Some(remote.id.clone()),
                        tool: remote.name.clone(),
                        plan: integration_plan(),
                        remember: None,
                    },
                },
                EventBody::ApprovalResolved {
                    id: action,
                    approved: true,
                },
                EventBody::ToolStarted {
                    id: action,
                    call_id: remote.id.clone(),
                    name: remote.name.clone(),
                    plan: integration_plan(),
                    recovery_hint: None,
                },
                result(Some(action), &remote, Status::Completed),
                result(None, &denied, Status::Denied),
                EventBody::ModelStarted {
                    step: 2,
                    context: None,
                },
                model("Branchable", vec![]),
                finished("completed"),
            ],
        )
        .await;
        log(
            &store,
            11,
            [user("Sourceonly"), model("", vec![]), finished("completed")],
        )
        .await;
        store
            .branch(SOURCE, BRANCH, Some(first_turn))
            .await
            .unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();

        let copied = store.events(BRANCH).await.unwrap();
        let source = store.events(SOURCE).await.unwrap();
        assert_eq!(copied.len(), first_turn as usize);
        for (actual, original) in copied.iter().zip(source) {
            let mut original = original;
            original.session_id = BRANCH;
            assert_eq!(
                serde_json::to_value(actual).unwrap(),
                serde_json::to_value(original).unwrap()
            );
        }
        let sessions = store.sessions(10).await.unwrap();
        let branch = sessions.iter().find(|entry| entry.id == BRANCH).unwrap();
        assert_eq!(branch.title, "Intro");
        assert_eq!(branch.model, "fixture-model");
        assert_eq!(branch.workspace.as_deref(), Some(WORKSPACE));
        assert_eq!(branch.parent_session_id, Some(SOURCE));
        assert_eq!(branch.parent_sequence, Some(first_turn));
        assert!(
            resume(&store, BRANCH, "other provider", WORKSPACE)
                .await
                .is_err()
        );
        assert!(
            resume(&store, BRANCH, SCOPE, "/workspace/other")
                .await
                .is_err()
        );
        let history = resume(&store, BRANCH, SCOPE, WORKSPACE).await.unwrap();
        assert!(matches!(
            history.as_slice(),
            [
                Message::User { .. },
                Message::Assistant { .. },
                Message::Tool { .. },
                Message::Tool { .. },
                Message::Assistant { .. }
            ]
        ));
        assert_eq!(store.search("Branchable").await.unwrap().len(), 2);
        assert_eq!(
            store.search("Sourceonly").await.unwrap()[0].session_id,
            SOURCE
        );

        store.delete(SOURCE).await.unwrap();
        let sessions = store.sessions(10).await.unwrap();
        assert_eq!(sessions[0].parent_session_id, Some(SOURCE));
        assert_eq!(
            store.search("Branchable").await.unwrap()[0].session_id,
            BRANCH
        );
        let next = store
            .acquire_session(BRANCH)
            .unwrap()
            .append(&Event {
                session_id: BRANCH,
                run_id: Uuid::from_u128(12),
                sequence: None,
                body: user("Independent"),
            })
            .await
            .unwrap();
        assert_eq!(next, first_turn + 1);
    }

    #[tokio::test]
    async fn branch_rejects_active_sessions_and_skips_unsettled_turns() {
        let directory = tempdir().unwrap();
        let path = directory.path().join("state");
        let store = Store::open(&path).unwrap();
        let other = Store::open(&path).unwrap();
        assert!(store.branch(SOURCE, BRANCH, None).await.is_err());
        create_source(&store).await;
        assert!(store.branch(SOURCE, BRANCH, None).await.is_err());
        assert!(store.branch(SOURCE, SOURCE, None).await.is_err());
        let first_turn = log(
            &store,
            20,
            [user("First"), model("", vec![]), finished("completed")],
        )
        .await;
        let declined = tool("missing_result");
        let unclosed_group = log(
            &store,
            21,
            [
                user("Skippedgroup"),
                model("", vec![declined]),
                finished("cancelled"),
            ],
        )
        .await;
        let interrupted = log(&store, 22, [user("Crashed")]).await;
        let last_settled = log(
            &store,
            23,
            [user("Later"), model("", vec![]), finished("completed")],
        )
        .await;
        let remote = tool("remote");
        let action = Uuid::from_u128(81);
        let uncertain = log(
            &store,
            24,
            [
                user("Pending"),
                model("", vec![remote.clone()]),
                EventBody::ToolStarted {
                    id: action,
                    call_id: remote.id.clone(),
                    name: remote.name.clone(),
                    plan: integration_plan(),
                    recovery_hint: None,
                },
                result(Some(action), &remote, Status::Uncertain),
                finished("needs_reconciliation"),
            ],
        )
        .await;
        assert!(resume(&other, SOURCE, SCOPE, WORKSPACE).await.is_err());
        for invalid in [
            0,
            first_turn - 1,
            unclosed_group,
            interrupted,
            uncertain,
            uncertain + 1,
        ] {
            assert!(other.branch(SOURCE, BRANCH, Some(invalid)).await.is_err());
            assert!(other.events(BRANCH).await.is_err());
        }

        let lease = store.lock(SOURCE).unwrap();
        assert!(other.branch(SOURCE, BRANCH, None).await.is_err());
        drop(lease);
        let lease = store.lock(BRANCH).unwrap();
        assert!(other.branch(SOURCE, BRANCH, None).await.is_err());
        drop(lease);

        other.branch(SOURCE, LATEST, None).await.unwrap();
        let copy = other.events(LATEST).await.unwrap();
        assert_eq!(
            copy.iter()
                .map(|event| event.sequence.unwrap())
                .collect::<Vec<_>>(),
            [
                1,
                2,
                first_turn,
                last_settled - 2,
                last_settled - 1,
                last_settled
            ]
        );
        for excluded in ["Skippedgroup", "Crashed", "Pending"] {
            let hits = other.search(excluded).await.unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].session_id, SOURCE);
        }
        assert!(resume(&other, LATEST, SCOPE, WORKSPACE).await.is_ok());
        assert!(other.acknowledge(LATEST, action).await.is_err());
        assert!(resume(&other, SOURCE, SCOPE, WORKSPACE).await.is_err());
        other.acknowledge(SOURCE, action).await.unwrap();
        assert!(resume(&other, SOURCE, SCOPE, WORKSPACE).await.is_ok());
        assert!(other.branch(SOURCE, LATEST, None).await.is_err());
        other.branch(LATEST, BRANCH, None).await.unwrap();
        let sessions = other.sessions(10).await.unwrap();
        let branch = sessions.iter().find(|entry| entry.id == BRANCH).unwrap();
        assert_eq!(branch.parent_session_id, Some(LATEST));
        assert_eq!(branch.parent_sequence, Some(last_settled));
    }
}
