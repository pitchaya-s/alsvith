use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

pub(super) enum Outcome {
    Result(Value),
    Error { code: i64, data: Option<Value> },
}

pub(super) enum Incoming {
    Response {
        id: Value,
        outcome: Outcome,
    },
    Request {
        id: Option<Value>,
        method: String,
        params: Option<Value>,
    },
}

#[derive(Deserialize)]
struct Message {
    jsonrpc: String,
    #[serde(default, deserialize_with = "present")]
    id: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    method: Option<Value>,
    params: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    result: Option<Value>,
    #[serde(default, deserialize_with = "present")]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct RpcError {
    code: i64,
    #[serde(rename = "message")]
    _message: String,
    data: Option<Value>,
}

fn present<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

pub(super) fn decode(bytes: &[u8]) -> Result<Incoming> {
    ensure!(
        bytes.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{'),
        "MCP JSON-RPC message must be an object"
    );
    let message: Message = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("invalid MCP JSON-RPC message"))?;
    ensure!(message.jsonrpc == "2.0", "invalid MCP JSON-RPC version");
    if let Some(method) = message.method {
        ensure!(
            message.result.is_none() && message.error.is_none(),
            "invalid MCP server message"
        );
        let Value::String(method) = method else {
            bail!("invalid MCP server method");
        };
        return Ok(Incoming::Request {
            id: message.id,
            method,
            params: message.params,
        });
    }
    let outcome = match (message.result, message.error) {
        (Some(value), None) => Outcome::Result(value),
        (None, Some(error)) => {
            ensure!(error.is_object(), "invalid MCP JSON-RPC error");
            let error: RpcError = serde_json::from_value(error)
                .map_err(|_| anyhow::anyhow!("invalid MCP JSON-RPC error"))?;
            Outcome::Error {
                code: error.code,
                data: error.data,
            }
        }
        _ => bail!("MCP JSON-RPC reply must have exactly one result or error"),
    };
    Ok(Incoming::Response {
        id: message.id.unwrap_or(Value::Null),
        outcome,
    })
}
