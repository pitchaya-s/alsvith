use std::collections::{BTreeMap, BTreeSet};

use alsvith_core::{Rule, ToolSpec};
use anyhow::Result;
use serde::{Serialize, Serializer, ser::SerializeSeq};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The worker settings and tool contracts used to check saved goal authority.
#[derive(Debug)]
pub(crate) struct GoalCatalog {
    before_tools: Vec<Value>,
    tools: BTreeMap<String, Value>,
    after_tools: Vec<Value>,
    lua_revisions: Vec<u8>,
    disabled_tools: BTreeSet<String>,
}

impl GoalCatalog {
    pub(crate) fn new(
        before_tools: impl Serialize,
        tools: impl IntoIterator<Item = (ToolSpec, Rule)>,
        after_tools: impl Serialize,
        lua_revisions: &BTreeMap<&str, &str>,
        disabled_tools: &BTreeSet<String>,
    ) -> Result<Self> {
        Ok(Self {
            before_tools: serde_json::from_value(canonical(before_tools)?)?,
            tools: tools
                .into_iter()
                .map(|(specification, rule)| {
                    let contract = canonical((&specification, rule))?;
                    Ok((specification.name, contract))
                })
                .collect::<Result<_>>()?,
            after_tools: serde_json::from_value(canonical(after_tools)?)?,
            lua_revisions: if lua_revisions.is_empty() {
                Vec::new()
            } else {
                serde_json::to_vec(lua_revisions)?
            },
            disabled_tools: disabled_tools.clone(),
        })
    }

    pub(crate) fn local_fingerprint(&self, include: impl Fn(&str) -> bool) -> Result<String> {
        let tools: Vec<_> = self
            .tools
            .iter()
            .filter_map(|(name, value)| include(name).then_some(value))
            .collect();

        // Keep the stored fingerprint's flat array encoding, with the tool list in its original slot.
        let mut digest = Sha256::new();
        let mut serializer = serde_json::Serializer::new(&mut digest);
        let mut fields =
            serializer.serialize_seq(Some(self.before_tools.len() + 1 + self.after_tools.len()))?;
        for field in &self.before_tools {
            fields.serialize_element(field)?;
        }
        fields.serialize_element(&tools)?;
        for field in &self.after_tools {
            fields.serialize_element(field)?;
        }
        fields.end()?;
        digest.update(&self.lua_revisions);
        Ok(format!("{:x}", digest.finalize()))
    }

    pub(crate) fn fingerprint(
        &self,
        local: &str,
        mcp_servers: &BTreeMap<String, String>,
    ) -> Result<String> {
        if mcp_servers.is_empty() && self.disabled_tools.is_empty() {
            return Ok(local.to_owned());
        }
        let declaration = (local, mcp_servers, &self.disabled_tools);
        Ok(format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&declaration)?)
        ))
    }
}

fn canonical(value: impl Serialize) -> Result<Value> {
    let mut value = serde_json::to_value(value)?;
    value.sort_all_objects();
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn catalog_matches_the_previous_fingerprint_encoding() -> Result<()> {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            description: "Fixture tool".into(),
            schema: json!({"type": "object", "additionalProperties": false}),
            needs_operator: false,
        };
        let read = (spec("files_read"), Rule::Allow);
        let lua = (spec("lua_fixture"), Rule::Ask);
        let revisions = BTreeMap::from([("lua_fixture", "fixture-revision")]);
        let prices = json!({"output": 2, "input": 1});
        let catalog = GoalCatalog::new(
            ("scope", "profile"),
            [lua.clone(), read.clone()],
            (&prices, 4096),
            &revisions,
            &BTreeSet::new(),
        )?;

        let mut previous = serde_json::to_value(("scope", "profile", [read, lua], &prices, 4096))?;
        previous.sort_all_objects();
        let mut digest = Sha256::new();
        serde_json::to_writer(&mut digest, &previous)?;
        serde_json::to_writer(&mut digest, &revisions)?;
        assert_eq!(
            catalog.local_fingerprint(|_| true)?,
            format!("{:x}", digest.finalize())
        );
        Ok(())
    }
}
