use crate::config::Policy;
use crate::session::TurnInput;
use crate::tools::{AdmittedMcpTools, AdmittedTools};
use anyhow::{Context, Result};
use rusqlite::OptionalExtension;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::{store::Store, tools::DELEGATE_TOOL};

pub(super) fn apply_session_limits(input: &mut TurnInput) {
    let Some(admission) = &mut input.tool_admission else {
        return;
    };
    let disabled = &input.disabled_tools;
    admission.builtins.retain(|name| !disabled.contains(name));
    admission.lua.retain(|name, _| !disabled.contains(name));
    if disabled.contains(DELEGATE_TOOL) {
        admission.delegation = None;
    }
    admission.mcp.retain(|id, entry| {
        if let AdmittedMcpTools::Discovered { tools } = entry {
            tools.retain(|name, _| !disabled.contains(name));
        }
        input
            .mcp_servers
            .as_ref()
            .is_some_and(|servers| servers.contains_key(id))
    });
    if !admission
        .mcp
        .values()
        .any(|entry| matches!(entry, AdmittedMcpTools::Deferred))
    {
        admission.mcp_profile = None;
    }
}

impl Store {
    pub async fn request_approval_policy(&self, request: Uuid) -> Result<Option<Policy>> {
        self.request_snapshot(request, "$.approval_policy").await
    }

    pub async fn request_tool_admission(&self, request: Uuid) -> Result<Option<AdmittedTools>> {
        self.request_snapshot(request, "$.tool_admission").await
    }

    async fn request_snapshot<T: DeserializeOwned + Send + 'static>(
        &self,
        request: Uuid,
        path: &'static str,
    ) -> Result<Option<T>> {
        self.read(move |database| {
            let snapshot: Option<String> = database
                .query_row(
                    "SELECT json_extract(input, ?2) FROM turn_queue WHERE request_id = ?1",
                    [request.to_string(), path.to_owned()],
                    |row| row.get(0),
                )
                .optional()?
                .with_context(|| format!("unknown request {request}"))?;
            snapshot
                .map(|snapshot| serde_json::from_str(&snapshot))
                .transpose()
                .with_context(|| format!("read {path} for request {request}"))
        })
        .await
    }
}
