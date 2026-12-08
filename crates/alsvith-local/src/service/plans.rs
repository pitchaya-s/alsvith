use alsvith_protocol::{PlanDraft, PlanSummary};
use anyhow::Result;
use uuid::Uuid;

use super::SessionService;

impl SessionService {
    pub async fn list_plans(&self, session: Uuid) -> Result<Vec<PlanSummary>> {
        self.store.list_plans(session).await
    }

    pub async fn plan(&self, id: Uuid) -> Result<PlanDraft> {
        self.store.plan(id).await
    }

    pub async fn discard_plan(&self, id: Uuid) -> Result<PlanDraft> {
        self.store.discard_plan(id).await
    }
}
