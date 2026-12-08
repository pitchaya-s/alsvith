use std::collections::BTreeMap;

use alsvith_core::Call;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Default)]
pub(in crate::provider::wire) struct Content(BTreeMap<u64, Block>);

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Block {
    Text {
        #[serde(default)]
        text: String,
    },
    Thinking {
        #[serde(default)]
        thinking: String,
        #[serde(default)]
        signature: String,
    },
    RedactedThinking {
        data: String,
    },
    ToolUse {
        id: String,
    },
}

impl Content {
    pub(super) fn start(&mut self, index: u64, block: &Value) -> Result<()> {
        let known = matches!(
            block["type"].as_str(),
            Some("text" | "thinking" | "redacted_thinking" | "tool_use")
        );
        if known {
            let block: Block =
                serde_json::from_value(block.clone()).context("invalid Messages content block")?;
            ensure!(
                self.0.insert(index, block).is_none(),
                "duplicate streamed block index"
            );
        }
        Ok(())
    }

    pub(super) fn text(&mut self, index: u64, delta: &str) {
        if let Some(Block::Text { text }) = self.0.get_mut(&index) {
            text.push_str(delta);
        }
    }

    pub(super) fn thinking(&mut self, index: u64, delta: &str) -> Result<()> {
        let Some(Block::Thinking { thinking, .. }) = self.0.get_mut(&index) else {
            anyhow::bail!("thinking block is missing");
        };
        thinking.push_str(delta);
        Ok(())
    }

    pub(super) fn signature(&mut self, index: u64, delta: &str) -> Result<()> {
        let Some(Block::Thinking { signature, .. }) = self.0.get_mut(&index) else {
            anyhow::bail!("signed thinking block is missing");
        };
        signature.push_str(delta);
        Ok(())
    }

    pub(in crate::provider::wire) fn continuation(self) -> Result<Option<Value>> {
        if !self.0.values().any(|block| {
            matches!(
                block,
                Block::Thinking { .. } | Block::RedactedThinking { .. }
            )
        }) {
            return Ok(None);
        }
        for block in self.0.values() {
            if let Block::Thinking { signature, .. } = block {
                ensure!(
                    !signature.is_empty(),
                    "model returned unsigned thinking with a tool call"
                );
            }
        }
        Ok(Some(json!({
            "anthropic_content": self.0.into_values().collect::<Vec<_>>(),
        })))
    }
}

pub(super) fn assistant_blocks(calls: &[Call]) -> Result<Option<Vec<Value>>> {
    let Some(saved) = calls
        .first()
        .and_then(|call| call.continuation.as_ref())
        .and_then(|wire| wire.get("anthropic_content"))
    else {
        return Ok(None);
    };
    let blocks: Vec<Block> = serde_json::from_value(saved.clone())
        .context("invalid saved Messages tool continuation")?;
    let mut calls = calls.iter();
    let mut content = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let Block::ToolUse { id } = &block {
            let call = calls
                .next()
                .filter(|call| call.id == *id)
                .context("saved Messages tool order differs from the tool receipts")?;
            content.push(tool_use(call));
        } else {
            content.push(serde_json::to_value(block)?);
        }
    }
    ensure!(
        calls.next().is_none(),
        "saved Messages content is missing a tool call"
    );
    Ok(Some(content))
}

pub(super) fn tool_use(call: &Call) -> Value {
    json!({"type":"tool_use", "id":call.id, "name":call.name, "input":call.arguments})
}
