use std::collections::BTreeMap;

use crate::session::TurnInput;
use crate::tools::AdmittedTools;
use anyhow::Result;
use rusqlite::Row;
use serde::{Deserialize, Serialize};

use super::{GoalEnvironment, decode};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum GoalAuthority {
    Declared(Box<GoalGrant>),
    CatalogDigest(String),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GoalGrant {
    pub fingerprint: String,
    pub mcp_servers: BTreeMap<String, String>,
    pub tools: AdmittedTools,
}

impl GoalAuthority {
    pub(crate) fn fingerprint(&self) -> &str {
        match self {
            Self::Declared(grant) => &grant.fingerprint,
            Self::CatalogDigest(digest) => digest,
        }
    }

    pub(super) fn restrict_turn(&self, input: &mut TurnInput) {
        match self {
            Self::Declared(grant) => {
                input.mcp_servers = Some(grant.mcp_servers.clone());
                input.tool_admission = Some(Box::new(grant.tools.clone()));
            }
            Self::CatalogDigest(_) => input.mcp_servers = Some(BTreeMap::new()),
        }
    }

    pub(super) fn from_row(row: &Row<'_>, index: usize) -> rusqlite::Result<Self> {
        let raw = row.get_ref(index)?.as_str()?;
        if raw.len() == 64 && raw.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(Self::CatalogDigest(raw.to_owned()));
        }
        decode(row, index)
    }
}

impl GoalEnvironment {
    pub(crate) fn satisfies(&self, expected: &GoalAuthority) -> Result<bool> {
        let expected = match expected {
            GoalAuthority::CatalogDigest(digest) => return Ok(digest == &self.local_catalog),
            GoalAuthority::Declared(grant) => grant,
        };
        let GoalAuthority::Declared(current) = &self.authority else {
            return Ok(false);
        };
        if expected.fingerprint == current.fingerprint {
            return Ok(true);
        }
        let Some(catalog) = &self.catalog else {
            return Ok(false);
        };
        let saved = &expected.tools.builtins;
        let available = &current.tools.builtins;
        if saved == available || !saved.is_subset(available) {
            return Ok(false);
        }

        // Check the saved tool catalog. The queued turn uses the saved admission to enforce it.
        let local =
            catalog.local_fingerprint(|name| !available.contains(name) || saved.contains(name))?;
        Ok(catalog.fingerprint(&local, &current.mcp_servers)? == expected.fingerprint)
    }
}
