use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::Duration,
};

use alsvith_core::{Action, Call, ToolSpec};
use anyhow::{Context, Result, bail, ensure};
use jsonschema::Validator;
use reqwest::header::HeaderMap;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::{
    McpPrompt, McpResource, ResourceMention,
    action::RemoteAction,
    catalog::{LiveCatalog, ToolCatalog},
    config::{ServerConfig, endpoint, valid_tool_name, validate_config},
    headers::ParameterHeaders,
    http::Http,
    prompts,
    protocol::{Connection, require_complete},
    resources,
    stdio::Stdio,
};
use crate::config::ToolFilter;

const MAX_PAGES: usize = 8;
const MAX_LISTED_TOOLS: usize = 512;
const MAX_REGISTERED_TOOLS: usize = 128;
const MAX_SCHEMA_BYTES: usize = 24 * 1024;
const MAX_ARGUMENT_BYTES: usize = 8 * 1024;
const MAX_JSON_DEPTH: usize = 24;
const MAX_JSON_NODES: usize = 2048;

#[derive(Clone)]
pub struct RemoteServer {
    id: String,
    settings: Arc<ServerConfig>,
    connection: Connection,
    catalog: Arc<ToolCatalog>,
    live: Arc<LiveCatalog>,
    call_timeout: Duration,
    prompts: Arc<[McpPrompt]>,
    prompt_error: Option<Arc<str>>,
    resources: Arc<[McpResource]>,
    resource_error: Option<Arc<str>>,
}

pub(super) struct Descriptor {
    pub(super) remote_name: String,
    pub(super) spec: ToolSpec,
    pub(super) parameter_headers: ParameterHeaders,
    input_validator: Validator,
    pub(super) output_validator: Option<Validator>,
    output_schema: Option<Arc<Value>>,
    pub(super) revision: String,
}

impl RemoteServer {
    pub(crate) fn is_stdio(&self) -> bool {
        self.settings.command.is_some()
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn reusable(&self, id: &str, config: &ServerConfig) -> bool {
        self.matches_configuration(id, config) && self.is_open()
    }

    pub(crate) fn matches_configuration(&self, id: &str, config: &ServerConfig) -> bool {
        self.id == id && self.settings.as_ref() == config
    }

    pub(crate) fn is_open(&self) -> bool {
        self.connection.is_open()
    }

    pub(crate) fn catalog_changed(&self) -> bool {
        self.catalog.epoch != self.connection.catalog_epoch()
    }

    pub(crate) fn refresh_pending(&self) -> bool {
        self.catalog_changed() || self.connection.watch_start_pending()
    }

    pub(crate) fn latest(&self) -> Self {
        Self {
            catalog: self.live.latest(),
            ..self.clone()
        }
    }

    pub(crate) fn tool_current(&self, name: &str) -> bool {
        let generation = self.connection.catalog_generation();
        self.catalog
            .tools
            .get(name)
            .is_some_and(|tool| self.live.permits(generation, tool))
    }

    pub fn contains(&self, name: &str) -> bool {
        self.catalog.tools.contains_key(name)
    }

    pub(crate) fn remote_name(&self, name: &str) -> Option<&str> {
        self.catalog
            .tools
            .get(name)
            .map(|tool| tool.remote_name.as_str())
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = (&str, &str)> {
        self.catalog
            .tools
            .iter()
            .map(|(scoped, tool)| (scoped.as_str(), tool.remote_name.as_str()))
    }

    pub async fn connect(name: &str, config: &ServerConfig, base: &Path) -> Result<Self> {
        validate_config(name, config)?;
        let timeout = Duration::from_secs(config.startup_timeout_sec);
        tokio::time::timeout(timeout, async {
            let connection = connect(name, config, base).await?;
            connection.watch_tools(timeout)?;
            let catalog = load_catalog(&connection, name, &config.tools).await?;
            // A server whose prompts cannot be listed still offers its tools.
            let (prompts, prompt_error) = match load_prompts(&connection, &config.prompts).await {
                Ok(prompts) => (prompts, None),
                Err(error) => (Arc::from([]), Some(Arc::from(format!("{error:#}")))),
            };
            let (resources, resource_error) = match load_resources(&connection, config).await {
                Ok(resources) => (resources, None),
                Err(error) => (Arc::from([]), Some(Arc::from(format!("{error:#}")))),
            };
            Ok(Self {
                id: name.into(),
                settings: Arc::new(config.clone()),
                connection,
                live: Arc::new(LiveCatalog::new(catalog.clone())),
                catalog,
                call_timeout: Duration::from_secs(config.tool_timeout_sec),
                prompts,
                prompt_error,
                resources,
                resource_error,
            })
        })
        .await
        .context("MCP discovery timed out")?
    }

    pub(crate) async fn refresh_catalog(&self) -> Result<Self> {
        let timeout = Duration::from_secs(self.settings.startup_timeout_sec);
        self.connection.watch_tools(timeout)?;
        let latest = self.latest();
        if !latest.catalog_changed() {
            return Ok(latest);
        }
        tokio::time::timeout(timeout, async {
            let _refresh = self.live.refresh.lock().await;
            let mut latest = self.latest();
            if latest.catalog_changed() {
                latest.catalog =
                    load_catalog(&self.connection, &self.id, &self.settings.tools).await?;
                self.live.publish(latest.catalog.clone());
            }
            Ok(latest)
        })
        .await
        .context("MCP catalog refresh timed out")?
    }

    /// The prompts this server offers, as listed when it connected.
    pub fn prompts(&self) -> &[McpPrompt] {
        &self.prompts
    }

    /// Why the server's prompts could not be listed.
    pub fn prompt_error(&self) -> Option<&str> {
        self.prompt_error.as_deref()
    }

    /// This server's prompts as slash commands.
    pub fn prompt_commands(&self) -> impl Iterator<Item = super::PromptCommand> + '_ {
        self.prompts
            .iter()
            .map(|prompt| super::PromptCommand::new(&self.id, prompt))
    }

    /// The resources this server offers, as listed when it connected.
    pub fn resources(&self) -> &[McpResource] {
        &self.resources
    }

    /// Why the server's resources could not be listed.
    pub fn resource_error(&self) -> Option<&str> {
        self.resource_error.as_deref()
    }

    /// This server's resources as `@` mentions.
    pub fn resource_mentions(&self) -> impl Iterator<Item = ResourceMention> + '_ {
        self.resources
            .iter()
            .map(|resource| ResourceMention::new(&self.id, resource))
    }

    /// Reads a listed resource and returns its text.
    pub async fn resource(&self, uri: &str) -> Result<String> {
        ensure!(
            self.resources.iter().any(|resource| resource.uri == uri),
            "MCP server {} offers no resource {uri:?}",
            self.id
        );
        ensure!(self.is_open(), "MCP server {} is not connected", self.id);
        resources::read(&self.connection, uri, self.call_timeout).await
    }

    /// Fetches a listed prompt with `arguments` and returns the text of its messages.
    pub async fn prompt(&self, name: &str, arguments: &BTreeMap<String, String>) -> Result<String> {
        ensure!(
            self.prompts.iter().any(|prompt| prompt.name == name),
            "MCP server {} offers no prompt {name:?}",
            self.id
        );
        ensure!(self.is_open(), "MCP server {} is not connected", self.id);
        prompts::get(&self.connection, name, arguments, self.call_timeout).await
    }

    pub fn specifications(&self) -> Vec<ToolSpec> {
        self.tool_specs().cloned().collect()
    }

    pub(crate) fn tool_specs(&self) -> impl Iterator<Item = &ToolSpec> {
        self.catalog.tools.values().map(|tool| &tool.spec)
    }

    pub(crate) fn output_schema(&self, name: &str) -> Option<Arc<Value>> {
        self.catalog.tools.get(name)?.output_schema.clone()
    }

    pub(crate) fn tool_revision(&self, name: &str) -> Option<&str> {
        self.catalog
            .tools
            .get(name)
            .map(|tool| tool.revision.as_str())
    }

    pub fn prepare(&self, call: &Call) -> Result<Option<Box<dyn Action>>> {
        let Some(tool) = self.catalog.tools.get(&call.name) else {
            return Ok(None);
        };
        ensure!(
            self.tool_current(&call.name),
            "MCP tool catalog changed before preparation"
        );
        ensure!(
            call.continuation.is_none(),
            "MCP tool continuations are unsupported"
        );
        ensure!(
            call.arguments.is_object(),
            "MCP tool arguments must be a JSON object"
        );
        bound_json(&call.arguments, MAX_ARGUMENT_BYTES).context("invalid MCP tool arguments")?;
        ensure!(
            tool.input_validator.is_valid(&call.arguments),
            "arguments do not match the registered MCP input schema"
        );
        let action = RemoteAction::prepare(
            self.connection.clone(),
            self.live.clone(),
            Arc::clone(tool),
            call.arguments.clone(),
            self.call_timeout,
        )?;
        Ok(Some(Box::new(action)))
    }
}

async fn connect(name: &str, config: &ServerConfig, base: &Path) -> Result<Connection> {
    if let Some(command) = &config.command {
        let changes = Arc::default();
        let io = Stdio::start(config, command, base, Arc::clone(&changes)).await?;
        return Connection::establish_stdio(
            io,
            config.destination(name),
            changes,
            config.watch_tool_list,
        )
        .await;
    }
    let destination = endpoint(config.url.as_deref().context("missing MCP endpoint URL")?)?;
    let owned = config.clone();
    let http = tokio::task::spawn_blocking(move || {
        let credential = owned
            .credential
            .as_deref()
            .map(crate::credentials::resolve)
            .transpose()
            .map_err(|_| anyhow::anyhow!("configured MCP credential is unavailable"))?;
        Http::new(destination, credential.as_deref(), owned.resolve_headers()?)
    })
    .await
    .context("MCP credential lookup failed")??;
    Connection::establish_http(http, config.watch_tool_list).await
}

async fn load_catalog(
    connection: &Connection,
    id: &str,
    filter: &ToolFilter,
) -> Result<Arc<ToolCatalog>> {
    if !connection.offers().tools {
        let epoch = connection.catalog_epoch();
        return Ok(Arc::new(ToolCatalog {
            epoch,
            tools: BTreeMap::new(),
        }));
    }
    // A notification between pages makes the entire result stale. Restart once
    // within the existing discovery deadline and publish only a coherent list.
    for _ in 0..2 {
        let epoch = connection.catalog_epoch();
        let tools = list_tools(connection, id, filter).await?;
        if epoch == connection.catalog_epoch() {
            return Ok(Arc::new(ToolCatalog { epoch, tools }));
        }
    }
    bail!("MCP tool catalog changed during discovery")
}

async fn load_resources(
    connection: &Connection,
    config: &ServerConfig,
) -> Result<Arc<[McpResource]>> {
    if !connection.offers().resources || !config.resources {
        return Ok(Arc::from([]));
    }
    Ok(resources::list(connection).await?.into())
}

async fn load_prompts(connection: &Connection, filter: &ToolFilter) -> Result<Arc<[McpPrompt]>> {
    let wanted = filter.defaults_on() || !filter.include.is_subset(&filter.exclude);
    if !connection.offers().prompts || !wanted {
        return Ok(Arc::from([]));
    }
    Ok(prompts::list(connection, filter).await?.into())
}

async fn list_tools(
    connection: &Connection,
    server: &str,
    filter: &ToolFilter,
) -> Result<BTreeMap<String, Arc<Descriptor>>> {
    let mut tools = BTreeMap::new();
    let mut seen = BTreeSet::new();
    let mut cursors = BTreeSet::new();
    let mut cursor = None;
    let mut count = 0;
    for _ in 0..MAX_PAGES {
        let params = cursor
            .take()
            .map_or_else(|| json!({}), |cursor| json!({"cursor": cursor}));
        let request = connection.request("tools/list", None, params, HeaderMap::new())?;
        let page = connection
            .send(&request)
            .await?
            .into_result()
            .context("list MCP tools")?;
        require_complete(&page, connection.is_current())?;
        let items = page
            .get("tools")
            .and_then(Value::as_array)
            .context("invalid MCP tool list")?;
        count += items.len();
        ensure!(
            count <= MAX_LISTED_TOOLS,
            "MCP tool list exceeds tool count limit"
        );
        for item in items {
            let Some(name) = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| valid_tool_name(name) && filter.selects(name))
            else {
                continue;
            };
            ensure!(
                seen.insert(name.to_owned()),
                "duplicate selected MCP tool {name:?}"
            );
            // Exclude unusable descriptors without exposing them to the model.
            let Ok(tool) = descriptor(server, name, item, connection) else {
                continue;
            };
            ensure!(
                tools
                    .insert(tool.spec.name.clone(), Arc::new(tool))
                    .is_none(),
                "duplicate scoped MCP tool name"
            );
            ensure!(
                tools.len() <= MAX_REGISTERED_TOOLS,
                "MCP server exposes more than {MAX_REGISTERED_TOOLS} tools. Narrow the server's tools filter"
            );
        }
        let next = match page.get("nextCursor") {
            None | Some(Value::Null) => {
                ensure!(
                    filter.defaults_on()
                        || !tools.is_empty()
                        || filter.include.is_subset(&filter.exclude),
                    "MCP server returned no usable tools matching tools.include"
                );
                return Ok(tools);
            }
            Some(value) => value
                .as_str()
                .filter(|cursor| !cursor.is_empty() && cursor.len() <= 1024)
                .context("invalid MCP tool list cursor")?,
        };
        ensure!(
            cursors.insert(next.to_owned()),
            "MCP tool list repeated a cursor"
        );
        cursor = Some(next.to_owned());
    }
    bail!("MCP tool list exceeds page limit")
}

fn descriptor(
    server: &str,
    name: &str,
    item: &Value,
    connection: &Connection,
) -> Result<Descriptor> {
    let schema = item
        .get("inputSchema")
        .context("missing MCP input schema")?;
    ensure!(
        schema.get("type").and_then(Value::as_str) == Some("object"),
        "MCP input schema must describe an object"
    );
    let input_validator = compile_schema(schema).context("invalid MCP input schema")?;
    let output_schema = item.get("outputSchema").cloned().map(Arc::new);
    let output_validator = output_schema
        .as_deref()
        .map(compile_schema)
        .transpose()
        .context("invalid MCP output schema")?;
    let description = match item.get("description") {
        None => "",
        Some(value) => value
            .as_str()
            .filter(|value| value.len() <= 2048)
            .context("invalid MCP tool description")?,
    };
    let parameter_headers = if connection.is_current() {
        ParameterHeaders::from_schema(schema)?
    } else {
        ParameterHeaders::default()
    };
    // Remote annotations cannot change the dispatcher's Integration policy.
    let spec = ToolSpec {
        name: scoped_name(server, name),
        description: format!("MCP tool {name} on {server}. {description}"),
        schema: schema.clone(),
        needs_operator: false,
    };
    let mut contract =
        serde_json::to_value((name, &spec, &output_schema, connection.protocol_version()))?;
    contract.sort_all_objects();
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &contract)?;
    Ok(Descriptor {
        remote_name: name.to_owned(),
        spec,
        parameter_headers,
        input_validator,
        output_validator,
        output_schema,
        revision: format!("{:x}", digest.finalize()),
    })
}

fn compile_schema(schema: &Value) -> Result<Validator> {
    bound_json(schema, MAX_SCHEMA_BYTES)?;
    check_schema_references(schema)?;
    Ok(crate::schema::validation_options().build(schema)?)
}

pub fn scoped_name(server: &str, tool: &str) -> String {
    let prefix = format!("mcp__{server}__");
    if prefix.len() + tool.len() <= 64 && !tool.contains('.') && !tool.starts_with("h_") {
        format!("{prefix}{tool}")
    } else {
        let digest = format!("{:x}", Sha256::digest(tool.as_bytes()));
        format!("{prefix}h_{}", &digest[..30])
    }
}

pub(crate) fn scoped_parts(name: &str) -> Option<(&str, &str)> {
    let (server, tool) = name.strip_prefix("mcp__")?.split_once("__")?;
    (name.len() <= 64 && valid_tool_name(tool) && !tool.contains('.')).then_some((server, tool))
}

fn bound_json(value: &Value, max_bytes: usize) -> Result<()> {
    fn measure(value: &Value, depth: usize, nodes: &mut usize, bytes: &mut usize) -> Result<()> {
        ensure!(
            depth <= MAX_JSON_DEPTH && *nodes < MAX_JSON_NODES,
            "MCP JSON exceeds nesting or node limit"
        );
        *nodes += 1;
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    *bytes = bytes
                        .checked_sub(key.len())
                        .context("MCP JSON exceeds byte limit")?;
                    measure(child, depth + 1, nodes, bytes)?;
                }
            }
            Value::Array(items) => {
                for item in items {
                    measure(item, depth + 1, nodes, bytes)?;
                }
            }
            Value::String(text) => {
                *bytes = bytes
                    .checked_sub(text.len())
                    .context("MCP JSON exceeds byte limit")?
            }
            _ => {}
        }
        Ok(())
    }
    let mut nodes = 0;
    let mut remaining = max_bytes;
    measure(value, 0, &mut nodes, &mut remaining)?;
    ensure!(
        serde_json::to_vec(value)?.len() <= max_bytes,
        "MCP JSON exceeds encoded byte limit"
    );
    Ok(())
}

fn check_schema_references(schema: &Value) -> Result<()> {
    match schema {
        Value::Object(fields) => {
            for (key, value) in fields {
                match key.as_str() {
                    "$ref" | "$dynamicRef" | "$recursiveRef" => ensure!(
                        value.as_str().is_some_and(|target| target.starts_with('#')),
                        "MCP schema requires an external reference"
                    ),
                    "properties" | "patternProperties" | "$defs" | "definitions"
                    | "dependentSchemas" => {
                        if let Some(schemas) = value.as_object() {
                            for child in schemas.values() {
                                check_schema_references(child)?;
                            }
                        }
                    }
                    "default" | "examples" | "enum" | "const" => {}
                    _ => check_schema_references(value)?,
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                check_schema_references(item)?;
            }
        }
        _ => {}
    }
    Ok(())
}
