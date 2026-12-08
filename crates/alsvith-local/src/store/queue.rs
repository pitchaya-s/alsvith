mod authority;
mod owned;
mod pause;
mod recovery;
mod scheduled;
pub(in crate::store) mod steering;

use crate::session::{RequestStatus, Scheduling, SessionPresetChanged, TurnInput, TurnReceipt};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params, types::Type};
use serde_json::Value;
use uuid::Uuid;

use crate::{automation::EventKind, mcp::ServerSelection};

use super::{SessionPreset, Store, automation, plans, presets, session_exists, use_connection};
pub(crate) use owned::OwnedQueue;
pub(super) use owned::repair_previous_owner;
pub(crate) use recovery::TurnCheckpoint;
pub(in crate::store) use scheduled::WORKER_TARGETS;

pub(super) const RECEIPT_FIELDS: &str =
    "request_id, session_id, profile, status, first_sequence, last_sequence, detail,
     substr(json_extract(input, '$.prompt'), 1, 160), cancel_requested,
     json_extract(input, '$.scheduling'),
     (EXISTS(SELECT 1 FROM run_holds WHERE run_holds.request_id = turn_queue.request_id)
      OR EXISTS(SELECT 1 FROM goals g WHERE g.current_request = turn_queue.request_id
                 AND turn_queue.status = 'running' AND (g.status = 'paused'
                 OR EXISTS (SELECT 1 FROM goal_workflow_holds h WHERE h.id = g.id)))),
     json_extract(input, '$.agent')";

pub(crate) struct Admission {
    pub session: Uuid,
    pub request: Uuid,
    pub resume: bool,
    pub scope: String,
    pub preset: SessionPreset,
    pub preset_check: PresetCheck,
    pub model: String,
    pub workspace: Option<String>,
    pub input: TurnInput,
    pub limit: u32,
}

pub(crate) enum PresetCheck {
    Unchecked,
    Unchanged(Option<Box<SessionPreset>>),
    Observed {
        preset: Option<Box<SessionPreset>>,
        conversation_view: Option<Uuid>,
    },
}

impl Store {
    pub(crate) async fn admit_turn(&self, mut admission: Admission) -> Result<TurnReceipt> {
        admission.input.validate()?;
        let store = self.clone();
        self.write(move |database| {
            let tx = database.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let key = admission.session.to_string();
            let stored_scope: Option<String> = tx.query_row(
                "SELECT scope FROM sessions WHERE id = ?1", [&key], |row| row.get(0)
            ).optional()?;
            let source_plan = if admission.input.plan.is_some() {
                ensure!(admission.resume, "use the plan's conversation to revise or apply it");
                ensure!(stored_scope.as_deref() == Some(&admission.scope), "session destination or workspace differs. Use the original connection and workspace");
                plans::bind_prompt(&store, &tx, admission.session, &mut admission.input)?
            } else {
                None
            };
            if let Some(prior) = read_receipt(&tx, admission.request)? {
                ensure!(prior.session_id == admission.session, "request ID belongs to another session");
                ensure!(stored_scope.as_deref() == Some(&admission.scope), "request destination or workspace differs");
                let prior_input: String = tx.query_row(
                    "SELECT input FROM turn_queue WHERE request_id = ?1",
                    [admission.request.to_string()], |row| row.get(0)
                )?;
                let prior_input: TurnInput = serde_json::from_str(&prior_input)?;
                // Retry with the tool and approval rules committed at admission.
                admission.input.disabled_tools.clone_from(&prior_input.disabled_tools);
                admission.input.approval_policy.clone_from(&prior_input.approval_policy);
                admission.input.mcp_servers.clone_from(&prior_input.mcp_servers);
                admission.input.tool_admission.clone_from(&prior_input.tool_admission);
                ensure!(
                    prior.profile == admission.preset.profile && prior_input == admission.input,
                    "request ID already has a different profile or input"
                );
                return observe_receipt(&store, &tx, prior);
            }
            if let Some(plan) = source_plan.as_ref() {
                plans::ensure_ready(&tx, plan)?;
            }
            if admission.resume {
                ensure!(stored_scope.is_some(), "session {} does not exist", admission.session);
                ensure!(stored_scope.as_deref() == Some(&admission.scope), "session destination or workspace differs. Use the original connection and workspace");
                super::edits::ensure_conversation_available(&tx, admission.session)?;
                let preset = presets::read(&tx, &key)?;
                if let PresetCheck::Observed { conversation_view, .. } = &admission.preset_check {
                    ensure!(
                        *conversation_view == super::transcript::active_view(&tx, &key)?,
                        "conversation history changed in another client"
                    );
                }
                if let PresetCheck::Unchanged(expected) | PresetCheck::Observed { preset: expected, .. } = admission.preset_check
                    && expected.as_deref() != preset.as_ref()
                {
                    return Err(SessionPresetChanged.into());
                }
                if let Some(preset) = preset {
                    admission.input.disabled_tools.extend(preset.disabled_tools);
                    if let Some(servers) = &mut admission.input.mcp_servers {
                        servers.retain(|id, admitted| match preset.mcp.get(id) {
                            Some(ServerSelection::Disabled) => false,
                            Some(ServerSelection::Enabled { definition })
                                if preset.profile == admission.preset.profile => definition == admitted,
                            _ => true,
                        });
                    }
                }
                if super::goals::is_goal_session(&tx, &key)? {
                    let steer = admission.input.steer_run
                        .context("use goal controls or branch this goal's conversation for a new turn")?;
                    steering::verify_goal_target(&tx, &key, steer)?;
                }
            } else {
                ensure!(stored_scope.is_none(), "session {} already exists. Use resume to add a new request", admission.session);
                tx.execute(
                    "INSERT INTO sessions (id, scope, model, workspace) VALUES (?1, ?2, ?3, ?4)",
                    params![&key, admission.scope, admission.model, admission.workspace],
                )?;
                presets::write(&tx, &key, &admission.preset)?;
            }

            if let Some(run) = admission.input.steer_run {
                steering::verify_target(&tx, &key, run, &admission.preset.profile, admission.input.agent.as_deref())?;
            }
            ensure!(
                queued_count(&tx, &key)? < admission.limit,
                "session already has {} queued requests",
                admission.limit
            );
            admission.input.disabled_tools.extend(admission.preset.disabled_tools);
            authority::apply_session_limits(&mut admission.input);
            let input = serde_json::to_string(&admission.input).context("serialize queued input")?;
            tx.execute(
                "INSERT INTO turn_queue (request_id, session_id, profile, input, status)
                 VALUES (?1, ?2, ?3, ?4, 'queued')",
                params![admission.request.to_string(), &key, admission.preset.profile, input],
            )?;
            plans::register_turn(&tx, &key, admission.request, &admission.input)?;
            if !admission.resume {
                automation::record_session_event(
                    &tx, EventKind::SessionCreated, admission.session, admission.request, None,
                )?;
            }
            tx.execute("UPDATE sessions SET updated_at = CURRENT_TIMESTAMP WHERE id = ?1", [&key])?;
            let receipt = read_receipt(&tx, admission.request)?.context("read admitted request")?;
            tx.commit()?;
            Ok(receipt)
        }).await
    }

    pub async fn request(&self, request: Uuid) -> Result<TurnReceipt> {
        let store = self.clone();
        // The lease can become free after the first read. The status check under
        // that lease must see later commits rather than remain on a prior snapshot.
        use_connection(&self.reader, move |db| {
            let receipt =
                read_receipt(db, request)?.with_context(|| format!("unknown request {request}"))?;
            observe_receipt(&store, db, receipt)
        })
        .await
    }

    pub async fn requests(&self, session: Uuid) -> Result<Vec<TurnReceipt>> {
        let store = self.clone();
        use_connection(&self.reader, move |db| {
            ensure!(session_exists(db, session)?, "session {session} does not exist");
            let receipts = {
                let mut statement = db.prepare(&format!(
                    "SELECT {RECEIPT_FIELDS} FROM turn_queue WHERE session_id = ?1
                     ORDER BY (status = 'queued') DESC, CASE WHEN status = 'queued' THEN rowid ELSE -rowid END LIMIT 256"
                ))?;
                statement.query_map([session.to_string()], receipt_row)?
                    .collect::<rusqlite::Result<Vec<_>>>()?
            };
            receipts.into_iter().map(|row| observe_receipt(&store, db, row)).collect()
        }).await
    }

    pub async fn cancel_queued(&self, request: Uuid) -> Result<TurnReceipt> {
        self.cancel_turn(request, false, None).await
    }

    /// Withdraws a queued turn or asks its current execution owner to cancel.
    pub async fn cancel_request(&self, request: Uuid) -> Result<TurnReceipt> {
        self.cancel_turn(request, true, None).await
    }

    pub(crate) async fn cancel_activity(&self, scope: super::ActivityScope) -> Result<TurnReceipt> {
        self.cancel_turn(scope.task.request_id, true, Some(scope))
            .await
    }

    async fn cancel_turn(
        &self,
        request: Uuid,
        allow_running: bool,
        scope: Option<super::ActivityScope>,
    ) -> Result<TurnReceipt> {
        let store = self.clone();
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            if let Some(scope) = scope {
                scope.validate(&tx)?;
            }
            let prior = read_receipt(&tx, request)?
                .with_context(|| format!("unknown request {request}"))?;
            let receipt = match prior.status {
                RequestStatus::Queued => {
                    tx.execute(
                        "UPDATE turn_queue SET status = 'cancelled', detail = 'withdrawn before execution'
                         WHERE request_id = ?1",
                        [request.to_string()],
                    )?;
                    let receipt = read_receipt(&tx, request)?.context("read withdrawn request")?;
                    automation::record_turn_outcome(&tx, &receipt)?;
                    receipt
                }
                RequestStatus::Running if allow_running => {
                    let mut active = observe_receipt(&store, &tx, prior)?;
                    if active.status == RequestStatus::Running && !active.cancel_requested {
                        tx.execute(
                            "UPDATE turn_queue SET cancel_requested = 1 WHERE request_id = ?1",
                            [request.to_string()],
                        )?;
                        active.cancel_requested = true;
                    }
                    active
                }
                _ if allow_running || prior.status == RequestStatus::Cancelled => prior,
                _ => anyhow::bail!("request {request} is {}", prior.status.as_str()),
            };
            tx.commit()?;
            Ok(receipt)
        })
        .await
    }

    pub(crate) async fn queued_count(&self, session: Uuid) -> Result<u32> {
        self.read(move |db| queued_count(db, &session.to_string()))
            .await
    }
}

pub(super) fn queued_count(db: &Connection, session: &str) -> Result<u32> {
    Ok(db.query_row(
        "SELECT count(*) FROM turn_queue WHERE session_id = ?1 AND status = 'queued'",
        [session],
        |row| row.get(0),
    )?)
}

pub(super) fn observe_receipt(
    store: &Store,
    db: &Connection,
    receipt: TurnReceipt,
) -> Result<TurnReceipt> {
    if receipt.status != RequestStatus::Running {
        return Ok(receipt);
    }
    let Some(_lease) = store.try_lock_session(receipt.session_id)? else {
        return Ok(receipt);
    };
    // The owner can settle between reading the row and acquiring the lease.
    let mut latest = read_receipt(db, receipt.request_id)?.context("request no longer exists")?;
    if latest.status == RequestStatus::Running {
        owned::recover_receipt(db, &mut latest)?;
    }
    Ok(latest)
}

pub(super) fn read_receipt(db: &Connection, request: Uuid) -> Result<Option<TurnReceipt>> {
    Ok(db
        .query_row(
            &format!("SELECT {RECEIPT_FIELDS} FROM turn_queue WHERE request_id = ?1"),
            [request.to_string()],
            receipt_row,
        )
        .optional()?)
}

pub(super) fn receipt_row(row: &Row<'_>) -> rusqlite::Result<TurnReceipt> {
    let uuid = |index| {
        let id: String = row.get(index)?;
        Uuid::parse_str(&id).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(index, Type::Text, Box::new(error))
        })
    };
    let status = serde_json::from_value(Value::String(row.get(3)?)).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(3, Type::Text, Box::new(error))
    })?;
    let scheduling = match row.get::<_, Option<String>>(9)? {
        None => Scheduling::OnDemand,
        Some(value) => serde_json::from_value(Value::String(value)).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(9, Type::Text, Box::new(error))
        })?,
    };
    Ok(TurnReceipt {
        request_id: uuid(0)?,
        session_id: uuid(1)?,
        profile: row.get(2)?,
        agent: row.get(11)?,
        status,
        scheduling,
        cancel_requested: row.get(8)?,
        pause_requested: row.get(10)?,
        first_sequence: row.get(4)?,
        last_sequence: row.get(5)?,
        detail: row.get(6)?,
        prompt_preview: row
            .get::<_, String>(7)?
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned(),
    })
}
