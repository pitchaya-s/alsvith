use std::{
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use alsvith_core::{Action, ActionContext, ActionResult, Call, Effect, Plan, ToolSpec};
use anyhow::{Context, Result, ensure};
use async_trait::async_trait;
use jsonschema::Validator;
use mlua::chunk::ChunkMode;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::{
    output::compile_schema,
    scripting::{sandbox, tool_sandbox, values::Values},
};

const MAX_MEMORY: usize = 8 * 1024 * 1024;
const MAX_TICKS: u32 = 2_000;
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
const MAX_RESULT_BYTES: usize = 64 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Declaration", into = "Declaration")]
pub struct LuaTool(Arc<Compiled>);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Declaration {
    description: String,
    input_schema: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_schema: Option<Arc<Value>>,
    script: String,
    #[serde(default = "default_timeout")]
    timeout_ms: u16,
}

struct Compiled {
    declaration: Declaration,
    input: Validator,
    output: Option<Validator>,
    digest: String,
}

fn default_timeout() -> u16 {
    500
}

impl fmt::Debug for LuaTool {
    fn fmt(&self, format: &mut fmt::Formatter<'_>) -> fmt::Result {
        format
            .debug_struct("LuaTool")
            .field("digest", &self.0.digest)
            .finish()
    }
}

impl From<LuaTool> for Declaration {
    fn from(tool: LuaTool) -> Self {
        tool.0.declaration.clone()
    }
}

impl TryFrom<Declaration> for LuaTool {
    type Error = anyhow::Error;

    fn try_from(declaration: Declaration) -> Result<Self> {
        ensure!(
            !declaration.description.trim().is_empty() && declaration.description.len() <= 4096,
            "a Lua tool needs a description of up to 4096 bytes"
        );
        ensure!(
            !declaration.script.trim().is_empty() && declaration.script.len() <= 16 * 1024,
            "a Lua tool script must contain 1 to 16384 bytes"
        );
        ensure!(
            (10..=5_000).contains(&declaration.timeout_ms),
            "Lua tool timeout_ms must be between 10 and 5000"
        );
        ensure!(
            declaration.input_schema.get("type").and_then(Value::as_str) == Some("object"),
            "a Lua tool input_schema must declare an object"
        );
        let input =
            compile_schema(&declaration.input_schema).context("compile Lua tool input_schema")?;
        let output = declaration
            .output_schema
            .as_deref()
            .map(compile_schema)
            .transpose()
            .context("compile Lua tool output_schema")?;
        sandbox(MAX_MEMORY, MAX_TICKS)?
            .load(&declaration.script)
            .set_mode(ChunkMode::Text)
            .set_name("Lua tool")
            .into_function()
            .context("compile Lua tool script")?;
        let mut value = serde_json::to_value(&declaration)?;
        value.sort_all_objects();
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?));
        Ok(Self(Arc::new(Compiled {
            declaration,
            input,
            output,
            digest,
        })))
    }
}

impl LuaTool {
    pub(super) fn specification(&self, name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            description: self.0.declaration.description.clone(),
            schema: self.0.declaration.input_schema.clone(),
            needs_operator: false,
        }
    }

    pub(super) fn output_schema(&self) -> Option<Arc<Value>> {
        self.0.declaration.output_schema.clone()
    }

    pub(super) fn digest(&self) -> &str {
        &self.0.digest
    }

    pub(super) fn prepare(&self, call: &Call) -> Result<Box<dyn Action>> {
        let preview = serde_json::to_string(&call.arguments)?;
        ensure!(
            preview.len() <= MAX_ARGUMENT_BYTES,
            "Lua tool arguments exceed 64 KiB"
        );
        ensure!(
            self.0.input.is_valid(&call.arguments),
            "Lua tool arguments do not match input_schema"
        );
        Ok(Box::new(LuaAction {
            plan: Plan {
                effect: Effect::LocalCompute,
                target: call.name.clone(),
                preview,
            },
            tool: self.clone(),
            arguments: call.arguments.clone(),
        }))
    }

    fn evaluate(&self, arguments: Value, cancel: CancellationToken) -> Result<String> {
        ensure!(!cancel.is_cancelled(), "Lua tool cancelled");
        let deadline =
            Instant::now() + Duration::from_millis(u64::from(self.0.declaration.timeout_ms));
        let lua = tool_sandbox(MAX_MEMORY, MAX_TICKS, deadline, cancel.clone())?;
        let values = Values::new(&lua)?;
        lua.globals()
            .set("args", values.to_lua(&lua, &arguments)?)?;
        let result = lua
            .load(&self.0.declaration.script)
            .set_mode(ChunkMode::Text)
            .set_name("Lua tool")
            .eval()
            .context("execute Lua tool script")?;
        let result = values
            .to_json(result)
            .context("convert Lua tool output to JSON")?;
        let content = serde_json::to_string(&result)?;
        ensure!(
            content.len() <= MAX_RESULT_BYTES,
            "Lua tool output exceeds 64 KiB"
        );
        ensure!(
            self.0
                .output
                .as_ref()
                .is_none_or(|validator| validator.is_valid(&result)),
            "Lua tool result does not match output_schema"
        );
        ensure!(!cancel.is_cancelled(), "Lua tool cancelled");
        ensure!(Instant::now() < deadline, "Lua tool reached its time limit");
        Ok(content)
    }
}

struct LuaAction {
    plan: Plan,
    tool: LuaTool,
    arguments: Value,
}

#[async_trait]
impl Action for LuaAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let Self {
            plan,
            tool,
            arguments,
        } = *self;
        match tokio::task::spawn_blocking(move || tool.evaluate(arguments, cancel)).await {
            Ok(Ok(content)) => ActionResult::Completed {
                content,
                source: plan.target,
                images: Vec::new(),
            },
            Ok(Err(error)) => ActionResult::Rejected(format!("{error:#}")),
            Err(error) => ActionResult::Rejected(format!("Lua tool worker stopped · {error}")),
        }
    }
}
