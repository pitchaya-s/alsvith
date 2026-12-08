use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use alsvith_core::Rule;

/// Decide each effect using the last matching pattern in a rule set.
#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PathRule {
    pub pattern: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub read: Option<Rule>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub edit: Option<Rule>,
}

/// Keep the order within each policy while intersecting decisions across policies.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum WorkspacePaths {
    Rules(Vec<PathRule>),
    Intersection { all_of: Vec<Vec<PathRule>> },
}

impl Default for WorkspacePaths {
    fn default() -> Self {
        Self::Rules(Vec::new())
    }
}

impl WorkspacePaths {
    pub fn layers(&self) -> &[Vec<PathRule>] {
        match self {
            Self::Rules(rules) => std::slice::from_ref(rules),
            Self::Intersection { all_of } => all_of,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.layers().iter().all(Vec::is_empty)
    }

    pub fn restrictive(&self) -> bool {
        self.layers().iter().flatten().any(|rule| {
            rule.read.is_some_and(|rule| rule != Rule::Allow)
                || rule.edit.is_some_and(|rule| rule != Rule::Allow)
        })
    }

    pub(super) fn restricted_by(&self, other: &Self) -> Self {
        let rules: BTreeSet<_> = self
            .layers()
            .iter()
            .chain(other.layers())
            .filter(|rules| !rules.is_empty())
            .collect();
        let mut all_of: Vec<_> = rules.into_iter().cloned().collect();
        match all_of.len() {
            0 => Self::default(),
            1 => Self::Rules(all_of.pop().expect("one rule set")),
            _ => Self::Intersection { all_of },
        }
    }
}
