use std::{collections::HashSet, fs::File, sync::Arc, time::Duration};

use alsvith_core::EventSink;
use anyhow::{Context, Result, ensure};
use tokio::{
    task::JoinSet,
    time::{MissedTickBehavior, interval},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::{
    engine::{Engine, RunSignals},
    store::{
        JournalReviewer, Store,
        goals::{GoalEnvironment, GoalWork},
        schedules::{ScheduleObservation, ScheduleWorker},
    },
};

enum Work {
    Queued(Uuid),
    Recover(Uuid),
    Verify,
}

pub struct QueueSupervisor {
    workers: Vec<Worker>,
    store: Store,
    limit: usize,
    targets: String,
    _lease: File,
}

struct Worker {
    engine: Arc<Engine>,
    environment: GoalEnvironment,
}

impl QueueSupervisor {
    pub fn new(primary: Arc<Engine>, additional: Vec<Engine>) -> Result<Self> {
        let store = primary.store.clone();
        let lease = store.acquire_background_supervisor()?;
        let limit = primary.config.settings.execution.concurrent_turns;
        let workers = std::iter::once(primary)
            .chain(additional.into_iter().map(Arc::new))
            .map(|engine| {
                ensure!(
                    engine.store.directory() == store.directory(),
                    "all queue workers must share the supervisor data directory"
                );
                Ok(Worker {
                    environment: engine.goal_environment()?,
                    engine,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let targets: Vec<_> = workers
            .iter()
            .map(|worker| {
                (
                    &worker.environment.scope,
                    &worker.environment.profile,
                    worker.engine.agent_name(),
                )
            })
            .collect();
        ensure!(
            targets
                .iter()
                .map(|(scope, profile, _)| (scope, profile))
                .collect::<HashSet<_>>()
                .len()
                == targets.len(),
            "each worker must have a distinct profile or model recipient"
        );
        Ok(Self {
            targets: serde_json::to_string(&targets)?,
            workers,
            store,
            limit,
            _lease: lease,
        })
    }

    pub async fn run(self, emit: EventSink, shutdown: CancellationToken) -> Result<()> {
        let cancel = shutdown.child_token();
        if !cancel.is_cancelled() {
            self.store
                .record_supervisor_start(self.targets.clone(), Uuid::new_v4())
                .await?;
        }
        let mut workers = JoinSet::new();
        let mut outcome = self.serve(&mut workers, emit, &cancel).await;
        cancel.cancel();
        while let Some(joined) = workers.join_next().await {
            let result = joined
                .context("background turn worker stopped")
                .and_then(|(_, result)| result);
            if outcome.is_ok() {
                outcome = result;
            }
        }
        outcome
    }

    async fn serve(
        &self,
        workers: &mut JoinSet<(Uuid, Result<()>)>,
        emit: EventSink,
        cancel: &CancellationToken,
    ) -> Result<()> {
        let limit = self.limit;
        let mut active = HashSet::with_capacity(limit);
        let mut tick = interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut cursor = 0;
        let mut outcome_cursor = 0;
        loop {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Ok(()),
                Some(joined) = workers.join_next(), if !workers.is_empty() => {
                    let (session, result) = joined.context("background turn worker stopped")?;
                    active.remove(&session);
                    result?;
                }
                _ = tick.tick() => {
                    outcome_cursor = self.store
                        .reconcile_automation_outcomes(self.targets.clone(), outcome_cursor)
                        .await?;
                    self.admit_scheduled_work(cancel).await?;
                    if active.len() == limit {
                        continue;
                    }
                    let goals = self.store.goal_candidates(self.targets.clone()).await?;
                    for candidate in goals {
                        if cancel.is_cancelled() || active.len() == limit {
                            break;
                        }
                        if active.contains(&candidate.session) {
                            continue;
                        }
                        let worker = &self.workers[candidate.worker];
                        let work = match self.store.advance_goal(candidate.session, &worker.environment).await? {
                            GoalWork::Idle => continue,
                            GoalWork::Recover(request) => Work::Recover(request),
                            GoalWork::Verify => Work::Verify,
                        };
                        active.insert(candidate.session);
                        Self::spawn(workers, &worker.engine, candidate.session, work, &emit, cancel);
                    }
                    let candidates = self.store.background_requests(self.targets.clone(), cursor).await?;
                    if candidates.is_empty() {
                        cursor = 0;
                    }
                    for candidate in candidates {
                        if cancel.is_cancelled() || active.len() == limit {
                            break;
                        }
                        cursor = candidate.cursor;
                        let session = candidate.session;
                        if !active.insert(session) {
                            continue;
                        }
                        let engine = &self.workers[candidate.worker].engine;
                        Self::spawn(workers, engine, session, Work::Queued(candidate.request), &emit, cancel);
                    }
                }
            }
        }
    }

    async fn admit_scheduled_work(&self, cancel: &CancellationToken) -> Result<()> {
        let due = self.store.due_schedules(self.targets.clone()).await?;
        if due.is_empty() || cancel.is_cancelled() {
            return Ok(());
        }
        let mut workers = Vec::with_capacity(self.workers.len());
        for worker in &self.workers {
            workers.push(ScheduleWorker {
                environment: worker.environment.clone(),
                scope_error: worker.engine.schedule_scope_error().await,
            });
        }
        let workers = Arc::<[ScheduleWorker]>::from(workers);
        for candidate in due {
            if cancel.is_cancelled() {
                break;
            }
            let observation = match &candidate.file {
                Some(file) => {
                    ScheduleObservation::File(match workers[file.worker].validate(&file.target) {
                        Ok(()) => {
                            self.workers[file.worker]
                                .engine
                                .observe_schedule_file(file.path.clone())
                                .await
                        }
                        Err(error) => Err(error),
                    })
                }
                None => ScheduleObservation::Time,
            };
            if cancel.is_cancelled() {
                break;
            }
            self.store
                .advance_schedule(candidate, workers.clone(), observation)
                .await?;
        }
        Ok(())
    }

    fn spawn(
        workers: &mut JoinSet<(Uuid, Result<()>)>,
        engine: &Arc<Engine>,
        session: Uuid,
        work: Work,
        emit: &EventSink,
        cancel: &CancellationToken,
    ) {
        let engine = engine.clone();
        let signals = RunSignals {
            reviewer: Arc::new(JournalReviewer::new(engine.store.clone(), session, |_| {})),
            emit: emit.clone(),
            cancel: cancel.child_token(),
        };
        workers.spawn(async move {
            let outcome = match work {
                Work::Queued(request) => engine
                    .run_background(session, request, signals)
                    .await
                    .with_context(|| format!("supervise request {request}"))
                    .map(|_| ()),
                Work::Verify => engine.verify_goal(session).await,
                Work::Recover(request) => {
                    let cancel = signals.cancel.clone();
                    match engine.recover_request(session, request, signals).await {
                        Err(error) if !cancel.is_cancelled() => {
                            engine
                                .store
                                .block_goal_request(
                                    session,
                                    request,
                                    format!("Recovery blocked · {error:#}"),
                                )
                                .await
                        }
                        _ => Ok(()),
                    }
                }
            };
            (session, outcome)
        });
    }
}
