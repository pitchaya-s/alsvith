use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use anyhow::{Context, Result, bail, ensure};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::config::ToolFilter;

use super::stdio::validate_stdio;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportKind {
    Stdio,
    StreamableHttp,
}

impl TransportKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::StreamableHttp => "Streamable HTTP",
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    #[serde(
        deserialize_with = "crate::config::list",
        skip_serializing_if = "BTreeSet::is_empty"
    )]
    pub env_vars: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env_credentials: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    pub enabled: bool,
    pub tools: ToolFilter,
    /// Which of the server's prompts become slash commands.
    #[serde(skip_serializing_if = "selects_every_prompt")]
    pub prompts: ToolFilter,
    /// Whether the server's resources are offered as `@` mentions.
    #[serde(skip_serializing_if = "is_true")]
    pub resources: bool,
    #[serde(skip_serializing_if = "watch_tool_list_default")]
    pub watch_tool_list: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub header_credentials: BTreeMap<String, String>,
    pub startup_timeout_sec: u64,
    pub tool_timeout_sec: u64,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            command: None,
            cwd: None,
            env: BTreeMap::new(),
            env_vars: BTreeSet::new(),
            env_credentials: BTreeMap::new(),
            url: None,
            credential: None,
            enabled: true,
            tools: ToolFilter::default(),
            prompts: ToolFilter::default(),
            resources: true,
            watch_tool_list: true,
            headers: BTreeMap::new(),
            header_credentials: BTreeMap::new(),
            startup_timeout_sec: 25,
            tool_timeout_sec: 30,
        }
    }
}

fn watch_tool_list_default(value: &bool) -> bool {
    *value
}

fn is_true(value: &bool) -> bool {
    *value
}

fn selects_every_prompt(filter: &ToolFilter) -> bool {
    *filter == ToolFilter::default()
}

impl ServerConfig {
    pub fn transport(&self) -> TransportKind {
        if self.command.is_some() {
            TransportKind::Stdio
        } else {
            TransportKind::StreamableHttp
        }
    }

    pub fn destination(&self, id: &str) -> String {
        self.url.clone().unwrap_or_else(|| {
            let executable = self.command.as_ref().and_then(|args| args.first());
            match executable {
                Some(executable) => format!("stdio:{id} ({executable})"),
                None => format!("stdio:{id}"),
            }
        })
    }

    pub(super) fn resolve_headers(&self) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        for (name, value) in &self.headers {
            headers.insert(header_name(name)?, header_value(value)?);
        }
        for (name, reference) in &self.header_credentials {
            let value = crate::credentials::resolve(reference)
                .map_err(|_| anyhow::anyhow!("configured MCP header credential is unavailable"))?;
            let mut value = header_value(&value)?;
            value.set_sensitive(true);
            headers.insert(header_name(name)?, value);
        }
        Ok(headers)
    }
}

pub fn validate_config(name: &str, config: &ServerConfig) -> Result<()> {
    validate_server_id(name)?;
    match (&config.command, config.url.as_deref()) {
        (Some(command), None) => {
            ensure!(
                config.credential.is_none()
                    && config.headers.is_empty()
                    && config.header_credentials.is_empty(),
                "credential, headers, and header_credentials require a URL"
            );
            validate_stdio(config, command)?;
        }
        (None, Some(url)) => {
            ensure!(
                config.cwd.is_none()
                    && config.env.is_empty()
                    && config.env_vars.is_empty()
                    && config.env_credentials.is_empty(),
                "cwd, env, env_vars, and env_credentials require a command"
            );
            endpoint(url)?;
            if let Some(reference) = config.credential.as_deref() {
                validate_reference(reference)?;
            }
            validate_headers(config)?;
        }
        _ => bail!("MCP server must define exactly one of command or url"),
    }
    ensure!(
        (1..=180).contains(&config.startup_timeout_sec)
            && (1..=600).contains(&config.tool_timeout_sec),
        "MCP timeouts must be 1–180 seconds for startup and 1–600 seconds for tools"
    );
    config.tools.validate(valid_tool_name)?;
    for (key, names) in [
        ("include", &config.prompts.include),
        ("exclude", &config.prompts.exclude),
    ] {
        ensure!(
            names.len() <= 256,
            "prompts.{key} accepts at most 256 names"
        );
        for name in names {
            ensure!(
                super::prompts::valid_prompt_name(name),
                "invalid prompt name {name:?} in prompts.{key}"
            );
        }
    }
    Ok(())
}

pub(crate) fn validate_server_id(name: &str) -> Result<()> {
    // Keep the namespace delimiter unambiguous and leave room for the tool ID.
    ensure!(
        name.len() <= 24 && !name.contains("__") && !name.ends_with('_'),
        "invalid MCP server alias"
    );
    crate::config::validate_id(name)
}

pub(crate) fn valid_tool_name(tool: &str) -> bool {
    !tool.is_empty()
        && tool.len() <= 128
        && tool
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

pub(super) fn validate_reference(reference: &str) -> Result<()> {
    if let Some(variable) = reference.strip_prefix("env:") {
        ensure!(
            !variable.is_empty()
                && variable.len() <= 128
                && variable
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_'),
            "invalid MCP environment credential reference"
        );
    } else if let Some(entry) = reference.strip_prefix("keyring:") {
        crate::config::validate_id(entry)
            .map_err(|_| anyhow::anyhow!("invalid MCP keyring credential reference"))?;
    } else {
        bail!("MCP credentials must be env:NAME or keyring:NAME references");
    }
    Ok(())
}

fn validate_headers(config: &ServerConfig) -> Result<()> {
    ensure!(
        config.headers.len() + config.header_credentials.len() <= 16,
        "configure at most 16 MCP headers"
    );
    let mut names = BTreeSet::new();
    if config.credential.is_some() {
        names.insert("authorization".to_owned());
    }
    for (name, value) in &config.headers {
        let name = header_name(name)?;
        header_value(value)?;
        ensure!(
            names.insert(name.to_string()),
            "conflicting MCP header {name}"
        );
    }
    for (name, reference) in &config.header_credentials {
        let name = header_name(name)?;
        validate_reference(reference)?;
        ensure!(
            names.insert(name.to_string()),
            "conflicting MCP header {name}"
        );
    }
    Ok(())
}

fn header_name(name: &str) -> Result<HeaderName> {
    ensure!(name.len() <= 80, "MCP header name exceeds 80 bytes");
    let name = HeaderName::from_bytes(name.as_bytes()).context("invalid MCP header name")?;
    ensure!(
        !name.as_str().starts_with("mcp-")
            && !matches!(
                name.as_str(),
                "host"
                    | "accept"
                    | "accept-encoding"
                    | "content-type"
                    | "content-length"
                    | "connection"
                    | "transfer-encoding"
                    | "proxy-authorization"
                    | "proxy-connection"
                    | "keep-alive"
                    | "upgrade"
                    | "te"
                    | "trailer"
                    | "referer"
            ),
        "MCP header {name} is reserved"
    );
    Ok(name)
}

fn header_value(value: &str) -> Result<HeaderValue> {
    ensure!(value.len() <= 8192, "MCP header value exceeds 8192 bytes");
    HeaderValue::from_str(value).map_err(|_| anyhow::anyhow!("invalid MCP header value"))
}

pub(super) fn endpoint(raw: &str) -> Result<Url> {
    ensure!(
        raw.len() <= 2048
            && !raw
                .chars()
                .any(|character| character.is_whitespace() || character.is_control())
            && !raw.contains('\\'),
        "invalid MCP endpoint URL"
    );
    let url = Url::parse(raw).map_err(|_| anyhow::anyhow!("invalid MCP endpoint URL"))?;
    let authority = raw
        .split_once("://")
        .map(|(_, rest)| rest.split('/').next().unwrap_or(rest));
    ensure!(
        authority.is_some_and(|authority| !authority.is_empty() && !authority.contains('@'))
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "MCP endpoint must be an explicit URL without userinfo, query, or fragment"
    );
    match (url.scheme(), url.host()) {
        ("https", Some(_)) | ("http", Some(Host::Domain("localhost"))) => Ok(url),
        ("http", Some(Host::Ipv4(ip))) if ip.is_loopback() => Ok(url),
        ("http", Some(Host::Ipv6(ip))) if ip.is_loopback() => Ok(url),
        _ => bail!("MCP endpoint requires HTTPS or explicit loopback HTTP"),
    }
}
