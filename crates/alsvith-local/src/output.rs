use std::{path::Path, sync::Arc};

use alsvith_core::OutputContract;
use anyhow::{Context, Result, anyhow, ensure};
use async_trait::async_trait;
use jsonschema::Validator;
use serde_json::Value;

use crate::schema::validation_options;

const MAX_SCHEMA_BYTES: usize = 64 * 1024;

pub fn read_output_schema(path: &Path) -> Result<Value> {
    let source = crate::config::read_text(path, MAX_SCHEMA_BYTES)?;
    let schema = serde_json::from_str(&source).context("read output schema as JSON")?;
    Ok(JsonOutput::new(schema)?.schema)
}

pub(crate) struct JsonOutput {
    schema: Value,
    validator: Arc<Validator>,
}

impl JsonOutput {
    pub(crate) async fn prepare(schema: Option<Value>) -> Result<Option<Self>> {
        let Some(schema) = schema else {
            return Ok(None);
        };
        Ok(Some(
            tokio::task::spawn_blocking(move || Self::new(schema)).await??,
        ))
    }

    fn new(schema: Value) -> Result<Self> {
        let validator = compile_schema(&schema)?;
        Ok(Self {
            schema,
            validator: Arc::new(validator),
        })
    }
}

/// Whether `text` is JSON that satisfies `schema`. A schema that does not compile matches nothing.
pub(crate) fn matches_schema(schema: &Value, text: &str) -> bool {
    let Ok(value) = serde_json::from_str::<Value>(text) else {
        return false;
    };
    compile_schema(schema).is_ok_and(|validator| validator.is_valid(&value))
}

pub(crate) fn compile_schema(schema: &Value) -> Result<Validator> {
    ensure!(
        schema.is_object(),
        "the output schema must be a JSON object"
    );
    ensure!(
        serde_json::to_vec(schema)?.len() <= MAX_SCHEMA_BYTES,
        "output schema exceeds 64 KiB"
    );
    validation_options()
        .should_validate_formats(true)
        .should_ignore_unknown_formats(false)
        .build(schema)
        .context("invalid output schema")
}

#[async_trait]
impl OutputContract for JsonOutput {
    fn schema(&self) -> &Value {
        &self.schema
    }

    async fn validate(&self, text: &str) -> Result<Value> {
        let text = text.to_owned();
        let validator = self.validator.clone();
        tokio::task::spawn_blocking(move || {
            let value = serde_json::from_str(&text)
                .map_err(|_| anyhow!("model output is not valid JSON"))?;
            ensure!(
                validator.is_valid(&value),
                "model output does not match the requested JSON schema"
            );
            Ok(value)
        })
        .await?
    }
}
