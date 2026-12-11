use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};

use agent_client_protocol::schema::{ListSessionsRequest, ListSessionsResponse, SessionInfo};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use alsvith_local::engine::WorkspaceSelection;

use super::{AcpResult, Error, State, invalid, operation, safe_text};

const PAGE_SIZE: u32 = 32;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct ListCursor {
    workspace: Option<u64>,
    updated_at: String,
    session: Uuid,
}

impl State {
    pub(super) async fn workspace_directory(
        &self,
        cwd: Option<&Path>,
    ) -> AcpResult<Option<PathBuf>> {
        let requested = if let Some(path) = cwd {
            if !path.is_absolute() {
                return Err(invalid("session cwd must be an absolute path"));
            }
            Some(tokio::fs::canonicalize(path).await.map_err(invalid)?)
        } else {
            None
        };
        let workspace = if let WorkspaceSelection::Directory(fixed) = &self.options.workspace {
            let fixed = tokio::fs::canonicalize(fixed).await.map_err(invalid)?;
            if requested
                .as_ref()
                .is_some_and(|requested| *requested != fixed)
            {
                return Err(invalid("session cwd differs from the selected workspace"));
            }
            Some(fixed)
        } else {
            requested
        };
        if let Some(path) = &workspace
            && !tokio::fs::metadata(path).await.map_err(invalid)?.is_dir()
        {
            return Err(invalid("session cwd must be a directory"));
        }
        Ok(workspace)
    }

    pub(super) async fn list_sessions(
        &self,
        request: ListSessionsRequest,
    ) -> AcpResult<ListSessionsResponse> {
        let workspace = self
            .workspace_directory(request.cwd.as_deref())
            .await?
            .map(|path| {
                path.into_os_string()
                    .into_string()
                    .map_err(|_| invalid("session cwd must be UTF-8"))
            })
            .transpose()?;
        let scope = workspace.as_deref().map(|path| {
            let mut hasher = DefaultHasher::new();
            path.hash(&mut hasher);
            hasher.finish()
        });
        let before = request
            .cursor
            .as_deref()
            .map(|token| {
                let cursor = decode_cursor(token)?;
                if cursor.workspace != scope {
                    return Err(invalid("session list cursor is for a different workspace"));
                }
                Ok((cursor.updated_at, cursor.session))
            })
            .transpose()?;
        let page = self.store.editor_sessions(workspace, before, PAGE_SIZE + 1);
        let mut page = tokio::select! {
            _ = self.shutdown.cancelled() => return Err(Error::new(-32800, "Request cancelled")),
            result = page => result.map_err(operation)?,
        };
        let more = page.len() > PAGE_SIZE as usize;
        page.truncate(PAGE_SIZE as usize);
        let next = if more && let Some(last) = page.last() {
            let cursor = ListCursor {
                workspace: scope,
                updated_at: last.updated_at.clone(),
                session: last.id,
            };
            let data = serde_json::to_vec(&cursor).map_err(|error| operation(error.into()))?;
            Some(URL_SAFE_NO_PAD.encode(data))
        } else {
            None
        };
        let sessions = page
            .into_iter()
            .map(|entry| {
                SessionInfo::new(entry.id.to_string(), entry.cwd)
                    .title(safe_text(&entry.title))
                    .updated_at(format!("{}Z", entry.updated_at.replace(' ', "T")))
            })
            .collect();
        Ok(ListSessionsResponse::new(sessions).next_cursor(next))
    }
}

fn decode_cursor(token: &str) -> AcpResult<ListCursor> {
    if token.len() > 512 {
        return Err(invalid("invalid session list cursor"));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(token)
        .map_err(|_| invalid("invalid session list cursor"))?;
    serde_json::from_slice(&bytes).map_err(|_| invalid("invalid session list cursor"))
}
