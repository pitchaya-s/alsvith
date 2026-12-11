use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::{
    Binding, FileEvent, FileMonitorState, FileSnapshot, PendingFile, SavedSchedule, ScheduleState,
    events, files, load, record,
};
use crate::{
    config::schedule::{Due, Missed, Overlap, Trigger},
    store::{
        Store,
        goals::{self, GoalEnvironment},
        queue::WORKER_TARGETS,
        workflows,
    },
};

pub(crate) struct ScheduleWorker {
    pub environment: GoalEnvironment,
    pub scope_error: Option<String>,
}

pub(crate) struct DueSchedule {
    id: Uuid,
    pending: Pending,
    pub file: Option<DueFile>,
}

enum Pending {
    Clock(i64),
    Event(i64),
}

pub(crate) struct DueFile {
    pub worker: usize,
    pub path: PathBuf,
    pub target: GoalEnvironment,
}

pub(crate) enum ScheduleObservation {
    Time,
    File(Result<FileSnapshot>),
}

struct Occurrence {
    due: Due,
    file: Option<FileEvent>,
    event: Option<events::WorkflowEventSource>,
    filtered: bool,
}

enum Assessment {
    Wait {
        pending: Option<PendingFile>,
        next_due: i64,
    },
    Occurrence(Occurrence),
}

impl ScheduleWorker {
    pub(crate) fn validate(&self, expected: &GoalEnvironment) -> Result<()> {
        ensure!(
            self.environment.scope == expected.scope
                && self.environment.profile == expected.profile,
            "select the original workspace and model for worker {:?}",
            expected.profile
        );
        ensure!(
            self.environment.satisfies(&expected.authority)?
                && self.environment.effort == expected.effort,
            "Worker {:?} settings changed. Restore the saved settings or review the definition with schedules install --replace",
            expected.profile
        );
        if let Some(error) = &self.scope_error {
            bail!(
                "Worker {:?} requires a supervisor restart: {error}",
                expected.profile
            );
        }
        Ok(())
    }
}

impl Store {
    pub(crate) async fn due_schedules(&self, targets: String) -> Result<Vec<DueSchedule>> {
        let now = goals::now_ms()?;
        self.read(move |db| {
            let mut statement = db.prepare(&format!(
                "{WORKER_TARGETS}
                 SELECT id, ready_ms, worker, watch_path, watch_target, event_id FROM (
                   SELECT s.id, s.next_due_ms AS ready_ms, w.worker,
                          json_extract(s.definition, '$.trigger.path') AS watch_path,
                          CASE WHEN f.schedule_id IS NOT NULL THEN json_extract(s.binding, '$.target') END AS watch_target,
                          NULL AS event_id, s.rowid AS schedule_order
                   FROM schedules s JOIN worker_targets w ON w.scope = s.scope AND w.profile = s.profile
                   LEFT JOIN schedule_file_monitors f ON f.schedule_id = s.id
                   WHERE s.state = 'active' AND s.next_due_ms <= ?2
                   UNION ALL
                   SELECT s.id, a.recorded_ms, w.worker, NULL, NULL, a.id, s.rowid
                   FROM schedules s JOIN worker_targets w ON w.scope = s.scope AND w.profile = s.profile
                   {next_event}
                   WHERE s.state = 'active'
                 ) ORDER BY ready_ms, schedule_order LIMIT 16",
                next_event = events::NEXT_EVENT,
            ))?;
            Ok(statement
                .query_map(params![targets, now], |row| {
                    let file = row
                        .get::<_, Option<String>>(3)?
                        .map(|path| -> rusqlite::Result<_> {
                            Ok(DueFile {
                                worker: row.get::<_, u32>(2)? as usize,
                                path: PathBuf::from(path),
                                target: goals::decode(row, 4)?,
                            })
                        })
                        .transpose()?;
                    Ok(DueSchedule {
                        id: goals::uuid(&row.get::<_, String>(0)?, 0)?,
                        pending: match row.get::<_, Option<i64>>(5)? {
                            Some(event) => Pending::Event(event),
                            None => Pending::Clock(row.get(1)?),
                        },
                        file,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await
    }

    pub(crate) async fn advance_schedule(
        &self,
        candidate: DueSchedule,
        workers: std::sync::Arc<[ScheduleWorker]>,
        observation: ScheduleObservation,
    ) -> Result<()> {
        self.write(move |db| {
            let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let id = candidate.id;
            let SavedSchedule {
                info,
                definition,
                file_monitor,
                ..
            } = load(&tx, id)?;
            let now = goals::now_ms()?;
            if info.state != ScheduleState::Active {
                return Ok(());
            }

            let key = id.to_string();
            let assessment = match candidate.pending {
                Pending::Clock(pending) => {
                    if info.next_due_ms != Some(pending) || pending > now {
                        return Ok(());
                    }
                    evaluate(&definition.trigger, pending, now, file_monitor, observation)
                }
                Pending::Event(event) => {
                    let Trigger::Event(trigger) = &definition.trigger else {
                        bail!("this schedule has no event trigger");
                    };
                    let Some(event) = events::pending_event(&tx, &key, event)? else {
                        return Ok(());
                    };
                    Ok(Assessment::Occurrence(Occurrence {
                        due: Due {
                            latest: event.recorded_ms,
                            next: Some(events::WAITING),
                            coalesced_since: None,
                        },
                        file: None,
                        event: Some(events::WorkflowEventSource {
                            event,
                            include_event: trigger.include_event,
                        }),
                        filtered: false,
                    }))
                }
            };
            let occurrence = match assessment {
                Ok(Assessment::Occurrence(occurrence)) => occurrence,
                Ok(Assessment::Wait { pending, next_due }) => {
                    files::record_pending(&tx, &key, pending, next_due)?;
                    tx.commit()?;
                    return Ok(());
                }
                Err(error) => {
                    block(
                        &tx,
                        &key,
                        &format!("Could not evaluate schedule · {error:#}"),
                    )?;
                    tx.commit()?;
                    return Ok(());
                }
            };

            let missed = definition.missed == Missed::Skip
                && now - occurrence.due.latest > i64::from(definition.grace_seconds) * 1_000;
            let (kind, detail, run_id) = if occurrence.filtered {
                (
                    "skipped_filter",
                    "File change is outside the selected change types",
                    None,
                )
            } else if missed {
                (
                    "skipped_missed",
                    "Occurrence exceeded the grace window",
                    None,
                )
            } else if definition.overlap == Overlap::Skip && has_unsettled_run(&tx, &key)? {
                (
                    "skipped_overlap",
                    "Previous workflow run still needs attention or execution",
                    None,
                )
            } else {
                let binding: Binding = tx.query_row(
                    "SELECT binding FROM schedules WHERE id = ?1",
                    [&key],
                    |row| goals::decode(row, 0),
                )?;
                let problem = std::iter::once(&binding.target)
                    .chain(binding.workflow.environments.values())
                    .find_map(|expected| worker_problem(expected, &workers));
                if let Some(problem) = problem {
                    block(&tx, &key, &problem)?;
                    tx.commit()?;
                    return Ok(());
                }
                let run = Uuid::new_v4();
                binding.workflow.admit(&tx, run, false)?;
                ("launched", "Workflow run admitted", Some(run))
            };

            let launches = info
                .launches
                .checked_add(u32::from(run_id.is_some()))
                .context("schedule exceeds the launch counter")?;
            let next = occurrence
                .due
                .next
                .filter(|_| definition.max_runs.is_none_or(|limit| launches < limit));
            settle(
                &tx,
                &key,
                occurrence,
                (kind, detail, run_id),
                launches,
                next,
            )?;
            tx.commit()?;
            Ok(())
        })
        .await
    }
}

fn evaluate(
    trigger: &Trigger,
    pending: i64,
    now: i64,
    file_monitor: Option<FileMonitorState>,
    observation: ScheduleObservation,
) -> Result<Assessment> {
    match (trigger, observation) {
        (Trigger::FileChange(watch), ScheduleObservation::File(snapshot)) => {
            let state = file_monitor.context("file monitor has no saved baseline")?;
            match files::observe(watch, state, snapshot?, now)? {
                files::FilePoll::Wait { pending, next_due } => {
                    Ok(Assessment::Wait { pending, next_due })
                }
                files::FilePoll::Change { event, due } => Ok(Assessment::Occurrence(Occurrence {
                    due: Due {
                        latest: due,
                        next: Some(watch.next_poll(now)?),
                        coalesced_since: None,
                    },
                    filtered: !watch.changes.contains(&event.change),
                    file: Some(event),
                    event: None,
                })),
            }
        }
        (trigger, ScheduleObservation::Time) => Ok(Assessment::Occurrence(Occurrence {
            due: trigger.timing()?.due(pending, now)?,
            file: None,
            event: None,
            filtered: false,
        })),
        (_, ScheduleObservation::File(_)) => bail!("this schedule has no file trigger"),
    }
}

fn worker_problem(expected: &GoalEnvironment, workers: &[ScheduleWorker]) -> Option<String> {
    let worker = workers.iter().find(|worker| {
        worker.environment.profile == expected.profile && worker.environment.scope == expected.scope
    });
    match worker {
        None => Some(format!(
            "Start the queue supervisor with worker {:?} in its saved model and workspace",
            expected.profile
        )),
        Some(worker) => worker
            .validate(expected)
            .err()
            .map(|error| format!("{error:#}")),
    }
}

fn has_unsettled_run(db: &Connection, id: &str) -> Result<bool> {
    let previous = db
        .query_row(
            "SELECT workflow_run_id FROM schedule_history
             WHERE schedule_id = ?1 AND workflow_run_id IS NOT NULL
             ORDER BY sequence DESC LIMIT 1",
            [id],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    previous.map_or(Ok(false), |run| workflows::has_unsettled_tasks(db, &run))
}

fn block(db: &Connection, key: &str, detail: &str) -> Result<()> {
    db.execute(
        "UPDATE schedules SET state = 'blocked', detail = ?2 WHERE id = ?1",
        params![key, detail],
    )?;
    record(db, key, "blocked", detail)
}

fn settle(
    db: &Connection,
    key: &str,
    occurrence: Occurrence,
    receipt: (&str, &str, Option<Uuid>),
    launches: u32,
    next: Option<i64>,
) -> Result<()> {
    let (kind, detail, run) = receipt;
    let due_ms = occurrence.event.is_none().then_some(occurrence.due.latest);
    let sequence = db.query_row(
        "INSERT INTO schedule_history (schedule_id, kind, detail, due_ms, coalesced_since_ms, workflow_run_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) RETURNING sequence",
        params![
            key, kind, detail, due_ms, occurrence.due.coalesced_since, run.map(|run| run.to_string()),
        ],
        |row| row.get(0),
    )?;
    if let Some(event) = occurrence.file {
        files::record_change(db, key, sequence, event)?;
    }
    if let Some(event) = occurrence.event {
        events::acknowledge(db, key, sequence, event)?;
    }
    let state = if next.is_some() {
        ScheduleState::Active
    } else {
        ScheduleState::Finished
    };
    db.execute(
        "UPDATE schedules SET state = ?2, next_due_ms = ?3, launches = ?4, detail = ?5 WHERE id = ?1",
        params![key, state.as_str(), next, launches, detail],
    )?;
    Ok(())
}
