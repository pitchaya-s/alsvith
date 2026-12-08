use std::{collections::BTreeSet, path::PathBuf};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::Discovery;
use crate::config::validate_id;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Overrides {
    decisions: Vec<Choice>,
    #[serde(skip)]
    required_groups: BTreeSet<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Choice {
    #[serde(flatten)]
    target: Target,
    enabled: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Target {
    Group(String),
    File(PathBuf),
}

impl Overrides {
    pub fn from_flags(enable: Vec<String>, disable: Vec<String>) -> Result<Self> {
        let mut overrides = Self::default();
        for (values, enabled) in [(enable, true), (disable, false)] {
            for name in values {
                let name = name.strip_prefix('@').unwrap_or(&name);
                validate_id(name)?;
                let target = Target::Group(name.into());
                let prior = overrides
                    .decisions
                    .iter()
                    .find(|choice| choice.target == target);
                ensure!(
                    prior.is_none_or(|choice| choice.enabled == enabled),
                    "conflicting switches for skill group @{name}"
                );
                overrides.set(target, enabled);
                overrides.required_groups.insert(name.into());
            }
        }
        Ok(overrides)
    }

    pub fn set_group(&mut self, group: &str, enabled: bool) {
        self.required_groups.remove(group);
        self.set(Target::Group(group.into()), enabled);
    }

    pub fn set_file(&mut self, source: PathBuf, enabled: bool) {
        self.set(Target::File(source), enabled);
    }

    fn set(&mut self, target: Target, enabled: bool) {
        self.decisions.retain(|choice| choice.target != target);
        self.decisions.push(Choice { target, enabled });
    }

    pub fn is_empty(&self) -> bool {
        self.decisions.is_empty()
    }

    pub(crate) fn snapshot(&self) -> Self {
        Self {
            decisions: self.decisions.clone(),
            required_groups: BTreeSet::new(),
        }
    }

    pub(crate) fn followed_by(mut self, newer: &Self) -> Self {
        for choice in &newer.decisions {
            self.set(choice.target.clone(), choice.enabled);
        }
        self.required_groups.clone_from(&newer.required_groups);
        self
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&Target, bool)> {
        self.decisions
            .iter()
            .map(|choice| (&choice.target, choice.enabled))
    }

    pub(crate) fn validate(&self, settings: &Discovery) -> Result<()> {
        for group in &self.required_groups {
            ensure!(
                settings.groups.contains_key(group),
                "unknown skill group @{group}"
            );
        }
        Ok(())
    }
}
