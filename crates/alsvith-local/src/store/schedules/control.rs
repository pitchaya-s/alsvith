use anyhow::{Result, ensure};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::{Binding, FileSnapshot, SavedSchedule, ScheduleState, events, files, load, record};
use crate::{
    config::schedule::{Schedule, Trigger},
    store::{Store, goals},
};

#[derive(Clone, Copy)]
pub enum ScheduleControl {
    Pause,
    Resume,
    Cancel,
}

impl Store {
    pub(crate) async fn install_schedule(
        &self,
        name: String,
        definition: Schedule,
        binding: Binding,
        baseline: Option<Result<FileSnapshot>>,
        paused: bool,
        replace: bool,
    ) -> Result<SavedSchedule> {
        let definition_json = serde_json::to_string(&definition)?;
        let binding_json = serde_json::to_string(&binding)?;
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let target = &binding.target;
            let existing = tx
                .query_row(
                    "SELECT id, definition = ?4 AND binding = ?5, state
                     FROM schedules WHERE scope = ?1 AND profile = ?2 AND name = ?3
                     ORDER BY rowid DESC LIMIT 1",
                    params![target.scope, target.profile, name, definition_json, binding_json],
                    |row| {
                        Ok((
                            goals::uuid(&row.get::<_, String>(0)?, 0)?,
                            row.get::<_, bool>(1)?,
                            ScheduleState::read(row, 2)?,
                        ))
                    },
                )
                .optional()?;
            if let Some((id, same_definition, _)) = existing {
                if same_definition {
                    return load(&tx, id);
                }
                ensure!(
                    replace,
                    "schedule {name:?} already exists as {id}. Use schedules install --replace to approve the new definition"
                );
            }
            let id = Uuid::new_v4();
            if let Some((old_id, _, state)) = existing
                && !state.is_terminal()
            {
                let old_key = old_id.to_string();
                let detail = format!("Replaced by schedule {id}");
                tx.execute(
                    "UPDATE schedules SET state = 'cancelled', next_due_ms = NULL, detail = ?2
                     WHERE id = ?1",
                    params![old_key, detail],
                )?;
                record(&tx, &old_key, "replaced", &detail)?;
            }
            let first = definition.trigger.first_due(goals::now_ms()?)?.unwrap_or(events::WAITING);
            let (state, detail) = if paused {
                (ScheduleState::Paused, "Installed paused")
            } else {
                (ScheduleState::Active, "Installed")
            };
            let key = id.to_string();
            tx.execute(
                "INSERT INTO schedules (id, name, workflow, scope, profile, workspace, definition,
                                        binding, state, next_due_ms, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    key, name, definition.workflow, target.scope, target.profile, target.workspace,
                    definition_json, binding_json, state.as_str(), first, detail
                ],
            )?;
            if let Some(baseline) = baseline.transpose()? {
                files::initialize(&tx, &key, baseline)?;
            }
            if let Trigger::Event(trigger) = &definition.trigger {
                events::subscribe(&tx, &key, trigger)?;
            }
            record(&tx, &key, "installed", detail)?;
            let schedule = load(&tx, id)?;
            tx.commit()?;
            Ok(schedule)
        })
        .await
    }

    pub async fn control_schedule(
        &self,
        id: Uuid,
        control: ScheduleControl,
    ) -> Result<SavedSchedule> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let schedule = load(&tx, id)?;
            let (state, kind, detail) = match control {
                ScheduleControl::Pause => (ScheduleState::Paused, "paused", "Paused by user"),
                ScheduleControl::Resume => (ScheduleState::Active, "resumed", "Resumed by user"),
                ScheduleControl::Cancel => {
                    (ScheduleState::Cancelled, "cancelled", "Cancelled by user")
                }
            };
            if schedule.info.state == state {
                return Ok(schedule);
            }
            ensure!(
                !schedule.info.state.is_terminal(),
                "this schedule has already finished or been cancelled"
            );
            let key = id.to_string();
            tx.execute(
                "UPDATE schedules SET state = ?2, detail = ?3,
                     next_due_ms = CASE WHEN ?4 THEN NULL ELSE next_due_ms END WHERE id = ?1",
                params![key, state.as_str(), detail, state.is_terminal()],
            )?;
            record(&tx, &key, kind, detail)?;
            let schedule = load(&tx, id)?;
            tx.commit()?;
            Ok(schedule)
        })
        .await
    }
}
