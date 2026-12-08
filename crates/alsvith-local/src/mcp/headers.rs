use std::collections::HashSet;

use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde_json::Value;

const MAX_PARAMETER_HEADERS: usize = 16;
const MAX_HEADER_BYTES: usize = 4096;
const MAX_PARAMETER_HEADER_BYTES: usize = 8192;

#[derive(Default)]
pub(super) struct ParameterHeaders(Vec<ParameterHeader>);

struct ParameterHeader {
    path: Vec<String>,
    name: HeaderName,
    kind: Kind,
}

enum Kind {
    String,
    Integer,
    Boolean,
}

impl ParameterHeaders {
    pub(super) fn from_schema(schema: &Value) -> Result<Self> {
        let mut headers = Self::default();
        headers.scan(schema, &[], true)?;
        let mut names = HashSet::new();
        ensure!(
            headers.0.iter().all(|header| names.insert(&header.name)),
            "duplicate MCP parameter header name"
        );
        Ok(headers)
    }

    fn scan(&mut self, schema: &Value, path: &[String], reachable: bool) -> Result<()> {
        match schema {
            Value::Object(map) => {
                if let Some(annotation) = map.get("x-mcp-header") {
                    ensure!(
                        reachable && !path.is_empty(),
                        "MCP parameter header is outside a named property"
                    );
                    let suffix = annotation
                        .as_str()
                        .filter(|name| !name.is_empty() && name.len() <= 80)
                        .context("invalid MCP parameter header name")?;
                    let name = HeaderName::from_bytes(format!("mcp-param-{suffix}").as_bytes())
                        .map_err(|_| anyhow::anyhow!("invalid MCP parameter header name"))?;
                    let kind = match map.get("type").and_then(Value::as_str) {
                        Some("string") => Kind::String,
                        Some("integer") => Kind::Integer,
                        Some("boolean") => Kind::Boolean,
                        _ => bail!("unsupported MCP parameter header type"),
                    };
                    ensure!(
                        self.0.len() < MAX_PARAMETER_HEADERS,
                        "too many MCP parameter headers"
                    );
                    self.0.push(ParameterHeader {
                        path: path.to_vec(),
                        name,
                        kind,
                    });
                }
                for (key, child) in map {
                    match key.as_str() {
                        "properties" | "patternProperties" | "$defs" | "definitions"
                        | "dependentSchemas" => {
                            if let Some(properties) = child.as_object() {
                                for (property, schema) in properties {
                                    let mut child_path = path.to_vec();
                                    child_path.push(property.clone());
                                    self.scan(
                                        schema,
                                        &child_path,
                                        reachable && key == "properties",
                                    )?;
                                }
                            } else {
                                self.scan(child, path, false)?;
                            }
                        }
                        "x-mcp-header" | "default" | "examples" | "enum" | "const" => {}
                        _ => self.scan(child, path, false)?,
                    }
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.scan(item, path, false)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn for_arguments(&self, arguments: &Value) -> Result<HeaderMap> {
        let mut headers = HeaderMap::new();
        let mut bytes = 0;
        for header in &self.0 {
            let value = header
                .path
                .iter()
                .try_fold(arguments, |value, key| value.get(key));
            let Some(value) = value.filter(|value| !value.is_null()) else {
                continue;
            };
            let mut value = match header.kind {
                Kind::String => encode_value(
                    value
                        .as_str()
                        .context("invalid MCP string header argument")?,
                )?,
                Kind::Integer => {
                    const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;
                    let integer = value
                        .as_f64()
                        .filter(|number| number.fract() == 0.0 && number.abs() <= MAX_SAFE_INTEGER)
                        .context("invalid MCP integer header argument")?
                        as i64;
                    encode_value(&integer.to_string())?
                }
                Kind::Boolean => encode_value(
                    if value
                        .as_bool()
                        .context("invalid MCP boolean header argument")?
                    {
                        "true"
                    } else {
                        "false"
                    },
                )?,
            };
            bytes += header.name.as_str().len() + value.as_bytes().len();
            ensure!(
                bytes <= MAX_PARAMETER_HEADER_BYTES,
                "MCP parameter headers exceed byte limit"
            );
            value.set_sensitive(true);
            headers.insert(header.name.clone(), value);
        }
        Ok(headers)
    }
}

pub(super) fn encode_value(value: &str) -> Result<HeaderValue> {
    ensure!(
        value.len() <= MAX_HEADER_BYTES,
        "MCP header value exceeds byte limit"
    );
    let needs_encoding = value.trim() != value
        || !value
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        || (value.starts_with("=?base64?") && value.ends_with("?="));
    if needs_encoding {
        let encoded = format!("=?base64?{}?=", STANDARD.encode(value));
        ensure!(
            encoded.len() <= MAX_HEADER_BYTES,
            "encoded MCP header value exceeds byte limit"
        );
        Ok(HeaderValue::from_str(&encoded)?)
    } else {
        Ok(HeaderValue::from_str(value)?)
    }
}
