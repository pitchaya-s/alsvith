use std::{fmt::Write as _, sync::Arc, time::Duration};

use alsvith_core::{Action, ActionContext, ActionResult, DOCUMENT_MEDIA_TYPE, Effect, Media, Plan};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use jsonschema::Validator;
use serde_json::{Value, json};

use super::{
    catalog::LiveCatalog,
    protocol::{Connection, Reply, Request, require_complete},
    registry::Descriptor,
    rpc::Outcome,
};

const CANCEL_TIMEOUT: Duration = Duration::from_secs(1);

pub(super) struct RemoteAction {
    plan: Plan,
    connection: Connection,
    catalog: Arc<LiveCatalog>,
    descriptor: Arc<Descriptor>,
    request: Request,
    timeout: Duration,
}

impl RemoteAction {
    pub(super) fn prepare(
        connection: Connection,
        catalog: Arc<LiveCatalog>,
        descriptor: Arc<Descriptor>,
        arguments: Value,
        timeout: Duration,
    ) -> Result<Self> {
        let headers = descriptor.parameter_headers.for_arguments(&arguments)?;
        let params = json!({"name": descriptor.remote_name, "arguments": arguments});
        let preview = format!(
            "MCP tools/call ({})\nPayload\n{}",
            descriptor.spec.name,
            review_json(&params)?
        );
        let plan = Plan {
            effect: Effect::Integration,
            target: connection.destination().to_owned(),
            preview,
        };
        let request =
            connection.request("tools/call", Some(&descriptor.remote_name), params, headers)?;
        Ok(Self {
            plan,
            connection,
            catalog,
            descriptor,
            request,
            timeout,
        })
    }

    fn outcome(&self, reply: Reply) -> ActionResult {
        let http_error = reply.http_status.filter(|status| !status.is_success());
        let result = match reply.outcome {
            Ok(Outcome::Result(result)) if http_error.is_none() => result,
            Ok(Outcome::Error {
                code: code @ (-32602 | -32601 | -32600 | -32022 | -32021 | -32020),
                ..
            }) if !http_error.is_some_and(|status| status.is_server_error()) => {
                return ActionResult::Rejected(format!(
                    "MCP server rejected the request (RPC {code})"
                ));
            }
            Ok(Outcome::Error { code, .. }) => return uncertain(format!("MCP RPC error {code}")),
            other => {
                return match http_error {
                    Some(status) => {
                        uncertain(format!("MCP endpoint returned HTTP {}", status.as_u16()))
                    }
                    None => match other {
                        Err(error) => uncertain(error),
                        _ => unreachable!(),
                    },
                };
            }
        };
        match tool_output(
            &result,
            self.connection.is_current(),
            self.descriptor.output_validator.as_ref(),
        ) {
            Ok(output) if output.is_error => {
                ActionResult::Rejected(format!("MCP tool reported an error. {}", output.content))
            }
            Ok(output) => ActionResult::Completed {
                content: output.content,
                source: format!(
                    "MCP {} at {}",
                    self.descriptor.remote_name,
                    self.connection.destination()
                ),
                media: output.media,
            },
            Err(error) => uncertain(error),
        }
    }
}

#[async_trait]
impl Action for RemoteAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        if cancel.is_cancelled() {
            return ActionResult::Rejected("MCP call cancelled before dispatch".into());
        }
        if !self.connection.is_open() {
            return ActionResult::Rejected("MCP connection closed before dispatch".into());
        }
        if !self
            .catalog
            .permits(self.connection.catalog_generation(), &self.descriptor)
        {
            return ActionResult::Rejected("MCP tool catalog changed before dispatch".into());
        }
        let stop = tokio::select! {
            biased;
            _ = cancel.cancelled() => "MCP call cancelled after dispatch began",
            reply = tokio::time::timeout(self.timeout, self.connection.send(&self.request)) => match reply {
                Ok(Ok(reply)) => return self.outcome(reply),
                Ok(Err(error)) => return uncertain(error),
                Err(_) => "MCP call timed out",
            },
        };
        let _ =
            tokio::time::timeout(CANCEL_TIMEOUT, self.connection.cancel(self.request.id())).await;
        uncertain(stop)
    }
}

fn uncertain(detail: impl std::fmt::Display) -> ActionResult {
    ActionResult::Uncertain(format!("{detail}. The remote outcome is unknown."))
}

struct ToolOutput {
    content: String,
    is_error: bool,
    media: Vec<Media>,
}

fn tool_output(result: &Value, current: bool, validator: Option<&Validator>) -> Result<ToolOutput> {
    require_complete(result, current)?;
    let is_error = match result.get("isError") {
        Some(value) => value.as_bool().context("invalid MCP tool error flag")?,
        None => false,
    };
    let structured = result.get("structuredContent");
    if let Some(validator) = validator.filter(|_| !is_error) {
        let value = structured.context("MCP result omitted required structured content")?;
        ensure!(
            validator.is_valid(value),
            "MCP result does not match the registered output schema"
        );
    }
    let content = result
        .get("content")
        .and_then(Value::as_array)
        .context("invalid MCP tool result content")?;
    let mut text = Vec::new();
    let mut media = Vec::new();
    let mut omitted = 0;
    for block in content {
        let field = |name| block.get(name).and_then(Value::as_str);
        match field("type") {
            Some("text") => text.push(field("text").context("invalid MCP text content")?),
            Some("image") => media.push(Media {
                media_type: field("mimeType")
                    .context("invalid MCP image content")?
                    .into(),
                data: field("data").context("invalid MCP image content")?.into(),
            }),
            Some("resource") => match embedded_media(block) {
                Some(found) => media.push(found),
                None => omitted += 1,
            },
            Some("audio" | "resource_link") => omitted += 1,
            _ => bail!("invalid MCP tool result block"),
        }
    }
    let mut output = json!({"text": text});
    if !media.is_empty() {
        output["attachments"] = json!(media.len());
    }
    if omitted != 0 {
        output["omittedNonTextBlocks"] = json!(omitted);
    }
    if let Some(structured) = structured {
        output["structuredContent"] = structured.clone();
    }
    Ok(ToolOutput {
        content: output.to_string(),
        is_error,
        media,
    })
}

/// An embedded resource whose binary contents the model can see as a picture or a document.
fn embedded_media(block: &Value) -> Option<Media> {
    let resource = block.get("resource")?;
    let media_type = resource.get("mimeType")?.as_str()?;
    let data = resource.get("blob")?.as_str()?;
    (media_type == DOCUMENT_MEDIA_TYPE || media_type.starts_with("image/")).then(|| Media {
        media_type: media_type.into(),
        data: data.into(),
    })
}

fn review_json(params: &Value) -> Result<String> {
    let mut preview = String::new();
    for character in serde_json::to_string(params)?.chars() {
        // Preserve the exact JSON value while making bidi and control codes visible.
        if character.is_control()
            || matches!(character, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        {
            for unit in character.encode_utf16(&mut [0; 2]) {
                write!(preview, "\\u{unit:04x}")?;
            }
        } else {
            preview.push(character);
        }
    }
    Ok(preview)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_and_documents_in_a_tool_result_reach_the_model_and_the_rest_are_counted() {
        let result = json!({"content": [
            {"type": "text", "text": "Rendered the chart."},
            {"type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo="},
            {"type": "audio", "mimeType": "audio/wav", "data": "UklGRg=="},
            {"type": "resource_link", "uri": "file:///chart.svg", "name": "chart"},
            {"type": "resource", "resource": {
                "uri": "file:///report.pdf", "mimeType": "application/pdf", "blob": "JVBERi0=",
            }},
            {"type": "resource", "resource": {
                "uri": "file:///notes.txt", "mimeType": "text/plain", "text": "Notes.",
            }},
        ]});
        let output = tool_output(&result, false, None).unwrap();
        assert!(!output.is_error);
        assert_eq!(
            output.media,
            [
                Media {
                    media_type: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                },
                Media {
                    media_type: "application/pdf".into(),
                    data: "JVBERi0=".into(),
                },
            ]
        );
        assert_eq!(
            serde_json::from_str::<Value>(&output.content).unwrap(),
            json!({"text": ["Rendered the chart."], "attachments": 2, "omittedNonTextBlocks": 3})
        );

        let broken = json!({"content": [{"type": "image", "mimeType": "image/png"}]});
        let error = tool_output(&broken, false, None).err().unwrap();
        assert_eq!(error.to_string(), "invalid MCP image content");
    }
}
