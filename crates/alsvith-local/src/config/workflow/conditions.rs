use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ArtifactInput, Input, InputValue};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum TaskCondition {
    Input(InputCondition),
    Artifact(ArtifactCondition),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InputCondition {
    pub input: String,
    pub equals: InputValue,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactCondition {
    pub artifact: ArtifactInput,
    pub pointer: String,
    pub equals: InputValue,
}

impl TaskCondition {
    pub(super) fn validate(&self, declarations: &BTreeMap<String, Input>) -> Result<()> {
        match self {
            Self::Input(condition) => declarations
                .get(&condition.input)
                .with_context(|| format!("unknown condition input {:?}", condition.input))?
                .validate(&condition.equals),
            Self::Artifact(condition) => condition.validate(),
        }
    }

    pub(super) fn skip_reason(&self, values: &BTreeMap<String, InputValue>) -> Option<String> {
        match self {
            Self::Input(condition) if values.get(&condition.input) != Some(&condition.equals) => {
                Some(format!("Input condition on {:?} is false", condition.input))
            }
            _ => None,
        }
    }

    pub(super) fn artifact(&self) -> Option<&ArtifactCondition> {
        match self {
            Self::Artifact(condition) => Some(condition),
            Self::Input(_) => None,
        }
    }
}

impl ArtifactCondition {
    fn validate(&self) -> Result<()> {
        let pointer = &self.pointer;
        let escapes = pointer
            .match_indices('~')
            .all(|(index, _)| matches!(pointer.as_bytes().get(index + 1), Some(b'0' | b'1')));
        ensure!(
            pointer.len() <= 1024 && (pointer.is_empty() || pointer.starts_with('/')) && escapes,
            "artifact condition needs a JSON pointer of up to 1024 bytes"
        );
        self.equals.validate_size()
    }

    pub(crate) fn matches(&self, document: &Value) -> Result<bool> {
        let value = document
            .pointer(&self.pointer)
            .with_context(|| format!("JSON pointer {:?} is absent", self.pointer))?;
        ensure!(
            value.is_boolean() || value.is_string() || value.is_i64(),
            "JSON pointer {:?} needs a boolean, string or signed integer",
            self.pointer
        );
        Ok(match &self.equals {
            InputValue::String(text) => value.as_str() == Some(text),
            InputValue::Integer(number) => value.as_i64() == Some(*number),
            InputValue::Boolean(flag) => value.as_bool() == Some(*flag),
        })
    }
}
