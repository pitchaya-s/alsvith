use std::collections::BTreeSet;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectionDefault {
    #[default]
    On,
    Off,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ToolFilter {
    pub default: SelectionDefault,
    #[serde(deserialize_with = "list")]
    pub include: BTreeSet<String>,
    #[serde(deserialize_with = "list")]
    pub exclude: BTreeSet<String>,
}

impl ToolFilter {
    pub fn only(include: BTreeSet<String>) -> Self {
        Self {
            default: SelectionDefault::Off,
            include,
            exclude: BTreeSet::new(),
        }
    }

    pub fn selects(&self, name: &str) -> bool {
        self.selects_alias(name, None)
    }

    pub fn selects_alias(&self, name: &str, alias: Option<&str>) -> bool {
        let contains = |names: &BTreeSet<String>| {
            names.contains(name) || alias.is_some_and(|name| names.contains(name))
        };
        !contains(&self.exclude)
            && (self.default == SelectionDefault::On || contains(&self.include))
    }

    pub fn defaults_on(&self) -> bool {
        self.default == SelectionDefault::On
    }

    pub fn validate(&self, valid_name: impl Fn(&str) -> bool) -> Result<()> {
        for (key, values) in [("include", &self.include), ("exclude", &self.exclude)] {
            ensure!(values.len() <= 256, "tools.{key} accepts at most 256 names");
            for name in values {
                ensure!(
                    valid_name(name),
                    "invalid tool name {name:?} in tools.{key}"
                );
            }
        }
        Ok(())
    }
}

/// Decode a list from a configuration layer that can represent an empty list as an empty table.
pub(crate) fn list<'de, D: serde::Deserializer<'de>, T: DeserializeOwned + Default>(
    deserializer: D,
) -> Result<T, D::Error> {
    let value = Value::deserialize(deserializer)?;
    if value.as_object().is_some_and(|table| table.is_empty()) {
        return Ok(T::default());
    }
    serde_json::from_value(value).map_err(serde::de::Error::custom)
}
