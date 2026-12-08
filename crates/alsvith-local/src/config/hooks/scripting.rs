use std::sync::Arc;

use anyhow::{Result, anyhow, bail, ensure};
use mlua::{Value, chunk::ChunkMode};
use serde::{Deserialize, Serialize};

use super::{Intent, Signal, validate_notice};
use crate::scripting::sandbox;

const MAX_MEMORY: usize = 2 * 1024 * 1024;
const MAX_TICKS: u32 = 20;
const SOURCE_NAME: &str = "UI hook";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Script {
    source: Arc<str>,
}

impl From<Script> for String {
    fn from(value: Script) -> Self {
        value.source.to_string()
    }
}

impl TryFrom<String> for Script {
    type Error = anyhow::Error;

    fn try_from(source: String) -> Result<Self> {
        ensure!(
            !source.trim().is_empty() && source.len() <= 8192,
            "a Lua hook must contain 1 to 8192 bytes"
        );
        sandbox(MAX_MEMORY, MAX_TICKS)?
            .load(&source)
            .set_mode(ChunkMode::Text)
            .set_name(SOURCE_NAME)
            .into_function()
            .map_err(|error| anyhow!("invalid Lua hook: {error}"))?;
        Ok(Self {
            source: source.into(),
        })
    }
}

impl Script {
    pub(super) fn evaluate(
        &self,
        signal: Signal<'_>,
        profile: &str,
        foreground: bool,
    ) -> Result<Option<Intent>> {
        let lua = sandbox(MAX_MEMORY, MAX_TICKS)?;
        let event = lua.create_table()?;
        event.set("name", signal.event.name())?;
        event.set("profile", profile)?;
        event.set("foreground", foreground)?;
        if !signal.tool.is_empty() {
            event.set("tool", signal.tool)?;
        }
        if !signal.status.is_empty() {
            event.set("status", signal.status)?;
        }
        lua.globals().set("event", event)?;
        let value = lua
            .load(self.source.as_ref())
            .set_mode(ChunkMode::Text)
            .set_name(SOURCE_NAME)
            .eval()
            .map_err(|error| anyhow!("Lua hook failed: {error}"))?;
        intent(value)
    }
}

fn intent(value: Value) -> Result<Option<Intent>> {
    let table = match value {
        Value::Nil => return Ok(None),
        Value::Table(table) => table,
        _ => bail!("a Lua hook must return nil or an action table"),
    };
    let mut action = None;
    let mut text = None;
    for pair in table.pairs::<String, Value>() {
        let (field, value) = pair?;
        let Value::String(value) = value else {
            bail!("Lua hook action fields must be strings");
        };
        let value = value.to_str()?.to_owned();
        match field.as_str() {
            "action" => action = Some(value),
            "text" => text = Some(value),
            _ => bail!("Lua hook returned an unknown action field"),
        }
    }
    Ok(Some(match (action.as_deref(), text) {
        (Some("bell"), None) => Intent::Bell,
        (Some("follow_transcript"), None) => Intent::FollowTranscript,
        (Some("notice"), Some(text)) => {
            validate_notice(&text)?;
            Intent::Notice(text)
        }
        _ => bail!("Lua hook returned an invalid action"),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::hooks::Lifecycle;

    #[test]
    fn script_receives_event_metadata_and_can_compute_its_notice() -> Result<()> {
        let hook = Script::try_from(
            r#"
                if event.name == "run_completed"
                    and not event.foreground and event.tool == nil then
                    return { action = "notice", text = string.upper(event.profile) .. " settled" }
                end
            "#
            .to_owned(),
        )?;
        assert!(
            matches!(hook.evaluate(Lifecycle::RunCompleted.into(), "code", false)?, Some(Intent::Notice(text)) if text == "CODE settled")
        );
        assert!(
            hook.evaluate(Lifecycle::RunCompleted.into(), "code", true)?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn malformed_hooks_fail_without_host_access_or_unbounded_execution() -> Result<()> {
        assert!(Script::try_from("if then".to_owned()).is_err());
        for (source, reason) in [
            ("return require('local')", "nil value"),
            ("while true do end", "instruction limit"),
            ("return { action = 'notice', text = 42 }", "must be strings"),
            (
                "return { action = 'notice', text = string.rep('a', 201) }",
                "1 to 200 bytes",
            ),
        ] {
            let hook = Script::try_from(source.to_owned())?;
            let error = hook
                .evaluate(Lifecycle::ToolFinished.into(), "general", false)
                .err()
                .unwrap();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
        Ok(())
    }
}
