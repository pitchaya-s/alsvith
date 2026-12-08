use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use alsvith_core::Rule;

type Layer = BTreeMap<String, ToolPermission>;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ToolRules {
    Rules(Layer),
    Intersection { all_of: Vec<Layer> },
}

impl Default for ToolRules {
    fn default() -> Self {
        Self::Rules(BTreeMap::new())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum ToolPermission {
    Decision(Rule),
    Arguments {
        #[serde(default = "allow")]
        default: Rule,
        #[serde(default)]
        rules: Vec<ToolInputRule>,
    },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInputRule {
    pub decision: Rule,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub arguments: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub argv_prefix: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_host: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct ToolRuleDecision {
    pub layer: usize,
    pub matched_rule: Option<usize>,
    pub decision: Rule,
}

impl ToolRules {
    pub fn layers(&self) -> &[Layer] {
        match self {
            Self::Rules(rules) => std::slice::from_ref(rules),
            Self::Intersection { all_of } => all_of,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.layers().iter().all(BTreeMap::is_empty)
    }

    /// The least restrictive decision a layer could return for the tool.
    pub fn catalog_rule(&self, name: &str) -> Rule {
        self.for_tool(name)
            .map(|(_, permission)| permission.catalog_rule())
            .max()
            .unwrap_or(Rule::Allow)
    }

    pub fn conditional(&self, name: &str) -> bool {
        self.for_tool(name).any(|(_, permission)| {
            matches!(permission, ToolPermission::Arguments { rules, .. } if !rules.is_empty())
        })
    }

    pub fn evaluate<'a>(
        &'a self,
        name: &'a str,
        arguments: &'a Value,
        host: Option<&'a str>,
    ) -> impl Iterator<Item = ToolRuleDecision> + 'a {
        self.for_tool(name)
            .map(move |(layer, permission)| permission.evaluate(layer, arguments, host))
    }

    fn for_tool<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = (usize, &'a ToolPermission)> + 'a {
        self.layers()
            .iter()
            .enumerate()
            .filter_map(move |(index, layer)| layer.get(name).map(|rules| (index + 1, rules)))
    }

    pub(super) fn restricted_by(&self, other: &Self) -> Self {
        let unique: BTreeMap<_, _> = self
            .layers()
            .iter()
            .chain(other.layers())
            .filter(|layer| !layer.is_empty())
            .map(|layer| {
                let mut key =
                    serde_json::to_value(layer).expect("tool policy contains JSON values");
                key.sort_all_objects();
                (key.to_string(), layer)
            })
            .collect();
        let mut all_of: Vec<_> = unique.into_values().cloned().collect();
        match all_of.len() {
            0 => Self::default(),
            1 => Self::Rules(all_of.pop().expect("one tool policy")),
            _ => Self::Intersection { all_of },
        }
    }
}

impl ToolPermission {
    fn catalog_rule(&self) -> Rule {
        match self {
            Self::Decision(rule) => *rule,
            Self::Arguments { default, rules } => rules
                .iter()
                .map(|rule| rule.decision)
                .min()
                .map_or(*default, |best| best.min(*default)),
        }
    }

    fn evaluate(&self, layer: usize, arguments: &Value, host: Option<&str>) -> ToolRuleDecision {
        let (decision, matched_rule) = match self {
            Self::Decision(rule) => (*rule, None),
            Self::Arguments { default, rules } => rules
                .iter()
                .enumerate()
                .filter(|(_, rule)| rule.matches(arguments, host))
                .max_by_key(|(_, rule)| rule.decision)
                .map_or((*default, None), |(index, rule)| {
                    (rule.decision, Some(index + 1))
                }),
        };
        ToolRuleDecision {
            layer,
            matched_rule,
            decision,
        }
    }
}

impl ToolInputRule {
    fn matches(&self, arguments: &Value, host: Option<&str>) -> bool {
        self.url_host
            .as_deref()
            .is_none_or(|expected| host == Some(expected))
            && self
                .arguments
                .iter()
                .all(|(pointer, value)| arguments.pointer(pointer) == Some(value))
            && self.argv_prefix.as_ref().is_none_or(|prefix| {
                arguments
                    .get("argv")
                    .and_then(Value::as_array)
                    .is_some_and(|argv| {
                        argv.len() >= prefix.len()
                            && argv
                                .iter()
                                .zip(prefix)
                                .all(|(actual, expected)| actual.as_str() == Some(expected))
                    })
            })
    }
}

fn allow() -> Rule {
    Rule::Allow
}
