#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    path::Path,
    sync::{PoisonError, RwLock},
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::sync::Mutex;

use crate::mcp::{RemoteServer, ServerConfig};

pub(in crate::engine) struct McpPool {
    servers: BTreeMap<String, Slot>,
}

#[derive(Default)]
struct Slot {
    startup: Mutex<()>,
    // Admission can still read the previous contract while a connection is being replaced.
    last: RwLock<Option<RemoteServer>>,
}

impl McpPool {
    pub(in crate::engine) fn new<'a>(ids: impl Iterator<Item = &'a String>) -> Self {
        Self {
            servers: ids.map(|id| (id.clone(), Slot::default())).collect(),
        }
    }

    pub(super) fn known(&self, id: &str, config: &ServerConfig) -> Option<RemoteServer> {
        let slot = self.servers.get(id)?;
        let current = slot.last.read().unwrap_or_else(PoisonError::into_inner);
        current
            .as_ref()
            .filter(|server| server.matches_configuration(id, config))
            .cloned()
    }

    pub(super) async fn connect(
        &self,
        id: &str,
        config: &ServerConfig,
        base: &Path,
    ) -> Result<RemoteServer> {
        let slot = self
            .servers
            .get(id)
            .context("MCP server is outside this worker's configuration")?;
        tokio::time::timeout(Duration::from_secs(config.startup_timeout_sec), async {
            let _startup = slot.startup.lock().await;
            if let Some(server) = self.known(id, config).filter(RemoteServer::is_open) {
                return server.refresh_catalog().await;
            }
            let server = RemoteServer::connect(id, config, base).await?;
            let replaced = slot
                .last
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .replace(server.clone());
            drop(replaced);
            Ok(server)
        })
        .await
        .context("MCP discovery timed out")?
    }
}
