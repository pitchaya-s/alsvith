use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::Value;

use super::{Profile, Settings, lua, merge, skills::Discovery};
use crate::mcp::ServerConfig;

#[derive(Clone)]
pub struct ProfileExtensions {
    pub mcp: BTreeMap<String, ServerConfig>,
    pub skills: Discovery,
}

#[derive(Clone, Default)]
pub struct SessionExtensions {
    pub mcp: Option<BTreeMap<String, ServerConfig>>,
    pub skills: Option<Discovery>,
}

#[derive(Clone, Copy)]
pub enum ExtensionSection {
    Mcp,
    Skills,
}

pub enum ExtensionEdit {
    Mcp(BTreeMap<String, ServerConfig>),
    Skills(Discovery),
}

impl ExtensionEdit {
    pub fn parse(section: ExtensionSection, source: &str) -> Result<Self> {
        match section {
            ExtensionSection::Mcp => {
                let servers: BTreeMap<String, ServerConfig> =
                    lua::read(source, "session MCP settings")?;
                validate_servers(&servers)?;
                Ok(Self::Mcp(servers))
            }
            ExtensionSection::Skills => {
                let skills: Discovery = lua::read(source, "session skill settings")?;
                skills.validate()?;
                Ok(Self::Skills(skills))
            }
        }
    }
}

impl ProfileExtensions {
    pub fn as_lua(&self, section: ExtensionSection) -> Result<String> {
        match section {
            ExtensionSection::Mcp => lua::serialize(&self.mcp),
            ExtensionSection::Skills => lua::serialize(&self.skills),
        }
    }

    pub(crate) fn apply_session(&mut self, session: &SessionExtensions) -> Result<()> {
        if let Some(servers) = &session.mcp {
            validate_servers(servers)?;
            self.mcp.clone_from(servers);
        }
        if let Some(skills) = &session.skills {
            skills.validate()?;
            self.skills.clone_from(skills);
        }
        Ok(())
    }
}

pub(super) fn validate_servers(servers: &BTreeMap<String, ServerConfig>) -> Result<()> {
    ensure!(servers.len() <= 8, "configure at most eight MCP servers");
    for (id, server) in servers {
        crate::mcp::validate_config(id, server).with_context(|| format!("MCP server {id:?}"))?;
    }
    Ok(())
}

impl Settings {
    pub fn extensions(&self, profile: &Profile) -> Result<ProfileExtensions> {
        let mcp = match &profile.mcp {
            None => self.mcp.clone(),
            Some(Value::Null) => {
                let mut servers = self.mcp.clone();
                for server in servers.values_mut() {
                    server.enabled = false;
                }
                servers
            }
            Some(overrides) => {
                ensure!(
                    overrides.is_object(),
                    "mcp must be a server table or alsvith.null"
                );
                let mut base = serde_json::to_value(&self.mcp)?;
                merge(&mut base, overrides.clone());
                serde_json::from_value(base).context("invalid MCP server overrides")?
            }
        };
        let skills = if profile.skills.is_empty() {
            self.skills.clone()
        } else {
            let mut base = serde_json::to_value(&self.skills)?;
            merge(&mut base, Value::Object(profile.skills.clone()));
            serde_json::from_value(base).context("invalid skill overrides")?
        };
        Ok(ProfileExtensions { mcp, skills })
    }
}
