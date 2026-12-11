use std::sync::Arc;

use agent_client_protocol::schema::{
    SessionConfigOption, SessionConfigOptionCategory, SessionConfigSelectOption,
    SetSessionConfigOptionRequest, SetSessionConfigOptionResponse,
};
use alsvith_core::ReasoningEffort;
use alsvith_local::engine::Engine;

use super::{AcpResult, Error, State, invalid, operation, session_id};

const EFFORT: &str = "reasoning_effort";

pub(super) fn available(engine: &Engine) -> Option<SessionConfigOption> {
    let levels = engine.model.effort_levels();
    if levels.is_empty() {
        return None;
    }
    let choices: Vec<_> = std::iter::once(ReasoningEffort::Default)
        .chain(levels.iter().copied())
        .map(|level| SessionConfigSelectOption::new(level.as_str(), level.as_str()))
        .collect();
    Some(
        SessionConfigOption::select(EFFORT, "Reasoning effort", engine.effort.as_str(), choices)
            .category(SessionConfigOptionCategory::ThoughtLevel),
    )
}

impl State {
    pub(super) async fn set_config_option(
        &self,
        request: SetSessionConfigOptionRequest,
    ) -> AcpResult<SetSessionConfigOptionResponse> {
        self.require_initialized()?;
        let id = session_id(&request.session_id)?;
        let session = self.session(id)?;
        let mut engine = tokio::select! {
            _ = self.shutdown.cancelled() => return Err(Error::new(-32800, "Request cancelled")),
            guard = session.engine.lock() => guard,
        };
        if !Arc::ptr_eq(&session, &self.session(id)?) {
            return Err(invalid("this session was closed and reopened"));
        }
        if request.config_id.0.as_ref() != EFFORT || engine.model.effort_levels().is_empty() {
            return Err(invalid(
                "configuration option is unavailable for this session",
            ));
        }
        let effort = request.value.0.parse().map_err(invalid)?;
        let replacement = engine.with_effort(effort).map_err(invalid)?;
        if engine.matches_session_scope(id).await.map_err(operation)? {
            let saved = engine.store.session_preset(id).await.map_err(operation)?;
            let mut preset = saved
                .clone()
                .unwrap_or_else(|| engine.session_preset().clone());
            preset.effort = Some(effort);
            engine
                .save_session_preset(id, saved, preset, false)
                .await
                .map_err(operation)?;
        }
        *engine = replacement;
        Ok(SetSessionConfigOptionResponse::new(
            available(&engine).into_iter().collect(),
        ))
    }
}
