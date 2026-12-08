use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::ServerConfig;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ServerSelection {
    Disabled,
    Enabled { definition: String },
}

impl ServerConfig {
    pub(crate) fn definition_fingerprint(&self, base: &Path) -> Result<String> {
        let mut digest = Sha256::new();
        digest.update(serde_json::to_vec(self)?);
        if self.command.is_some() {
            let base = std::path::absolute(base).context("resolve MCP working directory")?;
            digest.update([0]);
            digest.update(base.as_os_str().as_encoded_bytes());
        }
        Ok(format!("{:x}", digest.finalize()))
    }
}
