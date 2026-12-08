use std::path::{Component, Path, PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub fn is_workspace_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.as_os_str().len() <= 1024
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum FileCheck {
    Contains { path: PathBuf, contains: String },
    Sha256 { path: PathBuf, sha256: String },
    JsonSchema { path: PathBuf, schema: Value },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ReportCheck {
    Contains { contains: String },
    Equals { equals: String },
    JsonSchema { schema: Value },
}

impl ReportCheck {
    pub(super) fn validate(&self) -> Result<()> {
        match self {
            Self::Contains { contains } => validate_report_text(contains),
            Self::Equals { equals } => validate_report_text(equals),
            Self::JsonSchema { schema } => {
                ensure!(
                    schema.is_object(),
                    "each JSON report check needs an object schema"
                );
                Ok(())
            }
        }
    }

    pub fn description(&self) -> String {
        match self {
            Self::Contains { contains } => format!("The progress string must contain {contains:?}"),
            Self::Equals { equals } => format!("The progress string must equal {equals:?}"),
            Self::JsonSchema { .. } => {
                "The progress string must contain a JSON value that satisfies its schema".into()
            }
        }
    }
}

fn validate_report_text(text: &str) -> Result<()> {
    ensure!(
        !text.is_empty() && text.len() <= 4096,
        "each report text check needs 1 to 4096 bytes of expected text"
    );
    Ok(())
}

impl FileCheck {
    pub fn path(&self) -> &Path {
        match self {
            Self::Contains { path, .. }
            | Self::Sha256 { path, .. }
            | Self::JsonSchema { path, .. } => path,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            is_workspace_relative(self.path()),
            "each file check needs a relative workspace path of up to 1024 bytes"
        );
        match self {
            Self::Contains { contains, .. } => ensure!(
                !contains.is_empty() && contains.len() <= 4096,
                "each text check needs 1 to 4096 bytes of expected text"
            ),
            Self::Sha256 { sha256, .. } => ensure!(
                sha256.len() == 64 && sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "each SHA-256 check needs 64 hexadecimal digits"
            ),
            Self::JsonSchema { schema, .. } => {
                ensure!(schema.is_object(), "each JSON check needs an object schema");
            }
        }
        Ok(())
    }

    pub fn description(&self) -> String {
        let path = self.path().display();
        match self {
            Self::Contains { contains, .. } => format!("{path} must contain {contains:?}"),
            Self::Sha256 { sha256, .. } => format!("{path} must have SHA-256 digest {sha256}"),
            Self::JsonSchema { .. } => format!("{path} must satisfy its local JSON Schema"),
        }
    }
}
