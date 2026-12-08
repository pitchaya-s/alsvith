use std::collections::BTreeSet;

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;

use super::Settings;

#[derive(Serialize)]
pub struct SettingChange {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Value>,
}

impl Settings {
    pub fn changes_to(&self, newer: &Settings) -> Result<Vec<SettingChange>> {
        let before = serde_json::to_value(self)?;
        let after = serde_json::to_value(newer)?;
        let mut changes = Vec::new();
        compare(
            Some(&before),
            Some(&after),
            &mut String::new(),
            &mut changes,
        );
        Ok(changes)
    }
}

fn compare(
    before: Option<&Value>,
    after: Option<&Value>,
    path: &mut String,
    changes: &mut Vec<SettingChange>,
) {
    if before == after {
        return;
    }
    if let (Some(Value::Object(before)), Some(Value::Object(after))) = (before, after) {
        let keys: BTreeSet<_> = before.keys().chain(after.keys()).collect();
        let depth = path.len();
        for key in keys {
            path.push('/');
            path.push_str(&key.replace('~', "~0").replace('/', "~1"));
            compare(before.get(key), after.get(key), path, changes);
            path.truncate(depth);
        }
    } else {
        changes.push(SettingChange {
            path: path.clone(),
            before: before.cloned(),
            after: after.cloned(),
        });
    }
}
