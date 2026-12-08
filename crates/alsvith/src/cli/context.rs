use std::sync::Arc;

use alsvith_core::{CompactionOutcome, Event, EventBody, RunOutcome};
use alsvith_local::engine::Engine;
use anyhow::{Result, bail};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) async fn compact(engine: &Engine, session: Uuid) -> Result<u8> {
    let cancel = CancellationToken::new();
    let compact = engine.compact_session(
        session,
        Arc::new(|event: Event| {
            if let EventBody::ContextCompactionStarted {
                first_sequence,
                through_sequence,
            } = event.body
            {
                eprintln!("Summarizing events {first_sequence} through {through_sequence}");
            }
        }),
        &cancel,
    );
    tokio::pin!(compact);
    let result = tokio::select! {
        result = &mut compact => result,
        signal = tokio::signal::ctrl_c() => {
            signal?;
            cancel.cancel();
            compact.await
        }
    }?;
    match result {
        CompactionOutcome::Compacted(checkpoint) => {
            println!(
                "Context compacted through event {}",
                checkpoint.through_sequence
            );
        }
        CompactionOutcome::NothingToCompact => println!("No earlier turns available to compact"),
        CompactionOutcome::Stopped(RunOutcome::Cancelled) => {
            eprintln!("Context compaction cancelled");
            return Ok(130);
        }
        CompactionOutcome::Stopped(stop) => {
            bail!(
                "context compaction stopped: {}",
                stop.detail().unwrap_or(stop.kind())
            );
        }
        CompactionOutcome::Failed(reason) => bail!("context compaction failed: {reason}"),
    }
    Ok(0)
}
