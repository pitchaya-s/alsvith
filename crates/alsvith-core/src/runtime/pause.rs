use std::time::Duration;

use anyhow::Result;
use tokio::time::{Instant, sleep};
use uuid::Uuid;

use crate::EventBody;

use super::{Run, RunOutcome};

impl Run<'_> {
    pub(in crate::runtime) async fn wait_for_resume(
        &self,
        run: Uuid,
        deadline: Instant,
    ) -> Result<Result<(), RunOutcome>> {
        let limits = self.limits();
        match limits
            .while_running(deadline, self.journal.pause_requested())
            .await
        {
            Ok(Ok(false)) => return Ok(Ok(())),
            Ok(Ok(true)) => {}
            Ok(Err(error)) => return Err(error),
            Err(stop) => return Ok(Err(stop)),
        }
        self.commit(run, EventBody::RunPaused).await?;
        match limits
            .while_running(deadline, async {
                while self.journal.pause_requested().await? {
                    sleep(Duration::from_millis(100)).await;
                }
                Ok::<_, anyhow::Error>(())
            })
            .await
        {
            Ok(result) => result?,
            Err(stop) => return Ok(Err(stop)),
        }
        self.commit(run, EventBody::RunResumed).await?;
        Ok(Ok(()))
    }
}
