use std::{collections::HashSet, sync::Arc};

use alsvith_core::{Event, EventBody, Model};
use alsvith_local::{
    engine::{Engine, Options},
    supervisor::QueueSupervisor,
};
use anyhow::{Result, ensure};
use tokio_util::sync::CancellationToken;

use crate::safe_text;

pub(crate) async fn serve(
    engine: Engine,
    options: &Options,
    profiles: &[String],
    listen: bool,
) -> Result<()> {
    #[cfg(not(unix))]
    anyhow::ensure!(!listen, "the control socket is available on Unix");
    let engine = Arc::new(engine);
    let model = safe_text(engine.model.label());
    let profile = safe_text(&engine.profile);
    let workers = load_workers(&engine, options, profiles).await?;
    let worker_labels: Vec<_> = workers
        .iter()
        .map(|worker| (safe_text(&worker.profile), safe_text(worker.model.label())))
        .collect();
    let supervisor = QueueSupervisor::new(engine.clone(), workers)?;
    #[cfg(unix)]
    let socket = if listen {
        Some(alsvith_local::gateway::ControlSocket::bind(engine.store.directory()).await?)
    } else {
        None
    };
    let shutdown = CancellationToken::new();
    let requested = shutdown.clone();
    #[cfg(unix)]
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let signal = tokio::spawn(async move {
        #[cfg(unix)]
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {},
            _ = terminate.recv() => {},
        }
        #[cfg(not(unix))]
        let _ = tokio::signal::ctrl_c().await;
        requested.cancel();
    });
    println!("Queue supervisor ready · {profile} · {model}");
    for (profile, model) in worker_labels {
        println!("Queue worker · {profile} · {model}");
    }
    let run = supervisor.run(Arc::new(report), shutdown.clone());
    #[cfg(unix)]
    let result = if let Some(socket) = socket {
        println!(
            "Control socket · {}",
            safe_text(&socket.path().display().to_string())
        );
        let supervised = async {
            let result = run.await;
            shutdown.cancel();
            result
        };
        let served = async {
            let result = socket.run(engine, shutdown.clone()).await;
            shutdown.cancel();
            result
        };
        let (supervisor, socket) = tokio::join!(supervised, served);
        supervisor.and(socket)
    } else {
        run.await
    };
    #[cfg(not(unix))]
    let result = run.await;
    signal.abort();
    result
}

async fn load_workers(
    primary: &Engine,
    options: &Options,
    profiles: &[String],
) -> Result<Vec<Engine>> {
    let mut selected = HashSet::from([primary.profile.as_str()]);
    for profile in profiles {
        ensure!(
            selected.insert(profile.as_str()),
            "queue worker {profile:?} is already selected"
        );
        primary.config.profile(Some(profile))?;
    }
    let mut workers = Vec::with_capacity(profiles.len());
    for profile in profiles {
        workers.push(primary.load_supervisor_worker(options, profile).await?);
    }
    Ok(workers)
}

fn report(event: Event) {
    match event.body {
        EventBody::ApprovalRequired { review } => {
            eprintln!(
                "Review {} via alsvth review show {}",
                safe_text(&review.tool),
                review.id
            );
        }
        EventBody::QuestionAsked { question } => {
            eprintln!(
                "Questions for session {} · alsvth question show {}",
                event.session_id, question.id
            );
        }
        EventBody::McpUnavailable { server, summary } => {
            eprintln!(
                "MCP {} unavailable · {}",
                safe_text(&server),
                safe_text(&summary)
            );
        }
        EventBody::RunFinished {
            outcome, detail, ..
        } => {
            eprintln!("{} · session {}", safe_text(&outcome), event.session_id);
            if let Some(detail) = detail {
                eprintln!("{}", safe_text(&detail));
            }
        }
        _ => {}
    }
}
