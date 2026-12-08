use std::collections::BTreeMap;

use crate::session::TurnInput;
use crate::tools::AdmittedTools;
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

    pub(crate) fn accepts(&self, fingerprint: &str, local_catalog: &str) -> bool {
        match self {
            Self::Declared(grant) => grant.fingerprint == fingerprint,
            Self::CatalogDigest(digest) => digest == local_catalog,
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
    pub(crate) fn satisfies(&self, expected: &GoalAuthority) -> bool {
        expected.accepts(self.authority.fingerprint(), &self.local_catalog)
    }
}
