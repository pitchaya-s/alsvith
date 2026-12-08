use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::ProviderConfig;

/// Account setup saves data separately from the user's executable Lua file.
#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ManagedConnections {
    pub providers: BTreeMap<String, ProviderConfig>,
    pub profiles: BTreeMap<String, String>,
}

pub fn connections_path(config: &Path) -> PathBuf {
    config.with_extension("connections.json")
}

impl ManagedConnections {
    pub(super) fn overlay(self) -> Result<Value> {
        let profiles: Map<String, Value> = self
            .profiles
            .into_iter()
            .map(|(name, provider)| (name, serde_json::json!({ "provider": provider })))
            .collect();
        Ok(serde_json::json!({
            "providers": serde_json::to_value(self.providers)?,
            "profiles": profiles,
        }))
    }
}
