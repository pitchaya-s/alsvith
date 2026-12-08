use std::fmt::Write;

use anyhow::{Context, Result, ensure};
use mlua::{Table, Value as LuaValue, chunk::ChunkMode};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

use crate::scripting::{sandbox, values::Values};

const MAX_MEMORY: usize = 16 * 1024 * 1024;

/// Reads one environment variable for `alsvith.env`.
pub(super) type Environment = fn(&str) -> Option<String>;

pub(crate) fn read<T: DeserializeOwned>(source: &str, name: &str) -> Result<T> {
    serde_json::from_value(evaluate(source, name)?)
        .with_context(|| format!("validate Lua settings from {name}"))
}

/// Read the operator's own settings, which may consult the process environment.
///
/// Project files, session tables and Lua tools use `read`, so content from a workspace
/// or a model cannot copy environment values into settings.
pub(super) fn read_user<T: DeserializeOwned>(source: &str, name: &str) -> Result<T> {
    let environment: Environment = |variable| std::env::var(variable).ok();
    serde_json::from_value(evaluate_with(source, name, Some(environment))?)
        .with_context(|| format!("validate Lua settings from {name}"))
}

pub(super) fn evaluate(source: &str, name: &str) -> Result<Value> {
    evaluate_with(source, name, None)
}

fn evaluate_with(source: &str, name: &str, environment: Option<Environment>) -> Result<Value> {
    let lua = sandbox(MAX_MEMORY, 2_000)?;
    let values = Values::new(&lua)?;
    if let Some(environment) = environment {
        let read =
            lua.create_function(move |_, (variable, fallback): (String, Option<String>)| {
                let valid = variable
                    .bytes()
                    .enumerate()
                    .all(|(index, byte)| match byte {
                        b'A'..=b'Z' | b'a'..=b'z' | b'_' => true,
                        b'0'..=b'9' => index > 0,
                        _ => false,
                    });
                if variable.is_empty() || !valid {
                    return Err(mlua::Error::runtime(format!(
                        "invalid environment variable name {variable:?}"
                    )));
                }
                Ok(environment(&variable).or(fallback))
            })?;
        lua.globals().get::<Table>("alsvith")?.set("env", read)?;
    }
    let table: Table = lua
        .load(source)
        .set_name(name)
        .set_mode(ChunkMode::Text)
        .eval()
        .with_context(|| format!("evaluate {name} as Lua configuration"))?;
    let data = values.to_json(LuaValue::Table(table))?;
    ensure!(
        data.is_object(),
        "Lua configuration must return a string-keyed settings table"
    );
    Ok(data)
}

pub(super) fn serialize(value: &impl Serialize) -> Result<String> {
    let value = serde_json::to_value(value)?;
    Ok(format!("return {}\n", expression(&value)))
}

pub(super) fn expression(value: &Value) -> String {
    let mut text = String::new();
    encode(value, 0, &mut text);
    text
}

fn encode(value: &Value, depth: usize, text: &mut String) {
    match value {
        Value::Null => text.push_str("alsvith.null"),
        Value::Bool(value) => text.push_str(if *value { "true" } else { "false" }),
        Value::Number(value) => text.push_str(&value.to_string()),
        Value::String(value) => quoted(value, text),
        Value::Array(items) if items.is_empty() => text.push_str("alsvith.array({})"),
        Value::Array(items) => {
            text.push_str("{\n");
            for item in items {
                indent(depth + 1, text);
                encode(item, depth + 1, text);
                text.push_str(",\n");
            }
            indent(depth, text);
            text.push('}');
        }
        Value::Object(fields) if fields.is_empty() => text.push_str("{}"),
        Value::Object(fields) => {
            text.push_str("{\n");
            for (key, field) in fields {
                indent(depth + 1, text);
                text.push('[');
                quoted(key, text);
                text.push_str("] = ");
                encode(field, depth + 1, text);
                text.push_str(",\n");
            }
            indent(depth, text);
            text.push('}');
        }
    }
}

fn indent(depth: usize, text: &mut String) {
    text.push_str(&"  ".repeat(depth));
}

fn quoted(value: &str, text: &mut String) {
    text.push('"');
    for character in value.chars() {
        match character {
            '"' => text.push_str("\\\""),
            '\\' => text.push_str("\\\\"),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            ch if ch.is_ascii_control() => {
                let _ = write!(text, "\\{:03}", ch as u32);
            }
            ch => text.push(ch),
        }
    }
    text.push('"');
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn evaluates_computed_settings_and_round_trips_collection_types() {
        let input = r#"
            local function window(blocks)
                return blocks * 1024
            end
            return {
                model = "fixture-" .. string.lower("MODEL"),
                context_window = window(16),
                absent = alsvith.null,
                nested = { {}, alsvith.array({}), { "λ", -3, true } },
                ["control\0009"] = "tab\t newline\n quote\" slash\\",
            }
        "#;
        let value = evaluate(input, "settings.lua").unwrap();
        assert_eq!(
            value,
            json!({
                "model": "fixture-model",
                "context_window": 16384,
                "absent": null,
                "nested": [{}, [], ["λ", -3, true]],
                "control\09": "tab\t newline\n quote\" slash\\",
            })
        );
        assert_eq!(
            evaluate(&serialize(&value).unwrap(), "export.lua").unwrap(),
            value
        );
    }

    #[test]
    fn user_settings_read_the_environment_and_other_sources_cannot() {
        let environment: Environment = |variable| match variable {
            "MODEL_HOST" => Some("http://127.0.0.1:11434/v1".into()),
            "EMPTY" => Some(String::new()),
            _ => None,
        };
        let source = r#"
            return {
                host = alsvith.env("MODEL_HOST"),
                fallback = alsvith.env("UNSET_NAME", "default"),
                chosen = alsvith.env("UNSET_NAME") or "computed",
                absent = alsvith.env("UNSET_NAME") == nil,
                empty = alsvith.env("EMPTY", "unused"),
            }
        "#;
        assert_eq!(
            evaluate_with(source, "user.lua", Some(environment)).unwrap(),
            json!({
                "host": "http://127.0.0.1:11434/v1",
                "fallback": "default",
                "chosen": "computed",
                "absent": true,
                "empty": "",
            })
        );
        for name in ["", "1ST", "A B", "A=B", "PATH\0"] {
            let source = format!("return {{ value = alsvith.env({name:?}) }}");
            let error = evaluate_with(&source, "user.lua", Some(environment)).unwrap_err();
            assert!(
                format!("{error:#}").contains("invalid environment variable name"),
                "{error:#}"
            );
        }
        evaluate("assert(alsvith.env == nil); return {}", "project.lua").unwrap();
    }

    #[test]
    fn invalid_tables_have_actionable_diagnostics() {
        for (source, message) in [
            (
                "local value = {}; value.self = value; return value",
                "cyclic table",
            ),
            ("return { items = { [2] = 1 } }", "consecutive indices"),
            ("return { items = { 1, named = 2 } }", "named keys"),
            ("return { items = function() end }", "setting type function"),
        ] {
            let error = evaluate(source, "invalid.lua").unwrap_err();
            assert!(error.to_string().contains(message), "{error:#}");
        }
    }

    #[test]
    fn evaluation_has_no_host_io_and_stops_runaway_code() {
        evaluate(
            "assert(io == nil and os == nil and debug == nil and package == nil
                and dofile == nil and require == nil and load == nil); return {}",
            "libraries.lua",
        )
        .unwrap();

        let error = evaluate("while true do end", "runaway.lua").unwrap_err();
        assert!(format!("{error:#}").contains("instruction limit"));
    }
}
