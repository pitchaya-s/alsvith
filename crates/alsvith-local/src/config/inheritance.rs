use std::{collections::BTreeMap, path::PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};

use super::merge;

const MAX_ANCESTORS: usize = 32;
const MAX_RESOLVED_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn resolve_presets(
    settings: &mut Value,
    sources: &mut BTreeMap<String, PathBuf>,
) -> Result<()> {
    resolve(settings, sources, "agents", "agent")?;
    resolve(settings, sources, "profiles", "profile")?;
    resolve(settings, sources, "policies", "policy")
}

fn resolve(
    settings: &mut Value,
    sources: &mut BTreeMap<String, PathBuf>,
    section: &'static str,
    kind: &'static str,
) -> Result<()> {
    let Some(entries) = settings.get_mut(section).and_then(Value::as_object_mut) else {
        return Ok(());
    };
    if entries
        .values()
        .all(|profile| profile.get("extends").is_none())
    {
        return Ok(());
    }
    let mut resolver = Resolver {
        section,
        kind,
        entries,
        sources,
        effective: BTreeMap::new(),
        ancestors: Vec::new(),
        bytes: 0,
    };
    for name in entries.keys() {
        resolver.resolve(name)?;
    }
    *entries = resolver
        .effective
        .into_iter()
        .map(|(name, profile)| (name, profile.fields))
        .collect();
    Ok(())
}

struct Resolved {
    fields: Value,
    depth: usize,
}

struct Resolver<'a> {
    section: &'static str,
    kind: &'static str,
    entries: &'a Map<String, Value>,
    sources: &'a mut BTreeMap<String, PathBuf>,
    effective: BTreeMap<String, Resolved>,
    ancestors: Vec<String>,
    bytes: usize,
}

impl Resolver<'_> {
    fn resolve(&mut self, name: &str) -> Result<()> {
        let kind = self.kind;
        if self.effective.contains_key(name) {
            return Ok(());
        }
        if let Some(start) = self.ancestors.iter().position(|ancestor| ancestor == name) {
            let mut cycle = self.ancestors[start..].to_vec();
            cycle.push(name.into());
            bail!("{kind} inheritance cycle · {}", cycle.join(" → "));
        }
        ensure!(
            self.ancestors.len() < MAX_ANCESTORS,
            "{kind} inheritance exceeds {MAX_ANCESTORS} levels at {name:?}"
        );
        let mut own = self
            .entries
            .get(name)
            .with_context(|| format!("unknown {kind} {name:?}"))?
            .clone();
        self.ancestors.push(name.into());
        let parent = own
            .as_object_mut()
            .and_then(|fields| fields.remove("extends"));
        let (fields, depth) = match parent {
            None | Some(Value::Null) => (own, 1),
            Some(Value::String(parent)) => {
                ensure!(
                    self.entries.contains_key(&parent),
                    "{kind} {name:?} extends unknown {kind} {parent:?}"
                );
                self.resolve(&parent)?;
                let base = &self.effective[&parent];
                let depth = base.depth + 1;
                ensure!(
                    depth <= MAX_ANCESTORS,
                    "{kind} inheritance exceeds {MAX_ANCESTORS} levels at {name:?}"
                );
                inherit_sources(self.sources, self.section, &parent, name, &own);
                let mut fields = base.fields.clone();
                merge(&mut fields, own);
                (fields, depth)
            }
            Some(_) => bail!("{kind} {name:?} extends must be a {kind} name or alsvith.null"),
        };
        self.sources
            .remove(&format!("{}.{name}.extends", self.section));
        self.ancestors.pop();
        self.bytes += serde_json::to_vec(&fields)?.len();
        ensure!(
            self.bytes <= MAX_RESOLVED_BYTES,
            "resolved {} exceed the 8 MiB limit",
            self.section
        );
        self.effective
            .insert(name.into(), Resolved { fields, depth });
        Ok(())
    }
}

fn inherit_sources(
    sources: &mut BTreeMap<String, PathBuf>,
    section: &str,
    parent: &str,
    profile: &str,
    own: &Value,
) {
    let prefix = format!("{section}.{parent}.");
    let inherited: Vec<_> = sources
        .range(prefix.clone()..)
        .map_while(|(key, path)| key.strip_prefix(&prefix).map(|field| (field, path)))
        .filter(|(field, _)| !overwrites(own, field))
        .map(|(field, path)| (format!("{section}.{profile}.{field}"), path.clone()))
        .collect();
    sources.extend(inherited);
}

fn overwrites(own: &Value, field: &str) -> bool {
    let mut value = own;
    for key in field.split('.') {
        let Some(object) = value.as_object() else {
            return true;
        };
        let Some(next) = object.get(key) else {
            return false;
        };
        value = next;
    }
    true
}
