use std::{borrow::Cow, collections::BTreeMap};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

const MAX_TEXT_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputType {
    String,
    Integer,
    Boolean,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged)]
pub enum InputValue {
    String(String),
    Integer(i64),
    Boolean(bool),
}

impl InputValue {
    pub(super) fn kind(&self) -> InputType {
        match self {
            Self::String(_) => InputType::String,
            Self::Integer(_) => InputType::Integer,
            Self::Boolean(_) => InputType::Boolean,
        }
    }

    pub(super) fn text(&self) -> Cow<'_, str> {
        match self {
            Self::String(value) => Cow::Borrowed(value),
            Self::Integer(value) => Cow::Owned(value.to_string()),
            Self::Boolean(value) => Cow::Borrowed(if *value { "true" } else { "false" }),
        }
    }

    pub(super) fn validate_size(&self) -> Result<()> {
        ensure!(
            self.text().len() <= MAX_TEXT_BYTES,
            "workflow inputs must fit within 16 KiB"
        );
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    #[serde(rename = "type")]
    pub kind: InputType,
    pub description: Option<String>,
    pub default: Option<InputValue>,
}

impl Input {
    pub(super) fn validate(&self, value: &InputValue) -> Result<()> {
        ensure!(
            value.kind() == self.kind,
            "expected a {:?} input",
            self.kind
        );
        value.validate_size()
    }

    fn parse(&self, name: &str, supplied: &str) -> Result<InputValue> {
        let value = match self.kind {
            InputType::String => InputValue::String(supplied.to_owned()),
            InputType::Integer => InputValue::Integer(
                supplied
                    .parse()
                    .with_context(|| format!("input {name:?} needs an integer"))?,
            ),
            InputType::Boolean => InputValue::Boolean(
                supplied
                    .parse()
                    .with_context(|| format!("input {name:?} needs true or false"))?,
            ),
        };
        self.validate(&value)
            .with_context(|| format!("input {name:?}"))?;
        Ok(value)
    }
}

pub(super) fn resolve(
    declarations: &BTreeMap<String, Input>,
    supplied: &[String],
) -> Result<BTreeMap<String, InputValue>> {
    let mut result = BTreeMap::new();
    for assignment in supplied {
        let (name, value) = assignment
            .split_once('=')
            .context("supply workflow inputs as NAME=VALUE")?;
        let declaration = declarations
            .get(name)
            .with_context(|| format!("unknown workflow input {name:?}"))?;
        ensure!(
            !result.contains_key(name),
            "workflow input {name:?} was supplied twice"
        );
        result.insert(name.to_owned(), declaration.parse(name, value)?);
    }
    fill_defaults(declarations, result)
}

pub(super) fn resolve_bound(
    declarations: &BTreeMap<String, Input>,
    supplied: &BTreeMap<String, InputValue>,
) -> Result<BTreeMap<String, InputValue>> {
    for (name, value) in supplied {
        declarations
            .get(name)
            .with_context(|| format!("unknown workflow input {name:?}"))?
            .validate(value)
            .with_context(|| format!("input {name:?}"))?;
    }
    fill_defaults(declarations, supplied.clone())
}

fn fill_defaults(
    declarations: &BTreeMap<String, Input>,
    mut supplied: BTreeMap<String, InputValue>,
) -> Result<BTreeMap<String, InputValue>> {
    for (name, declaration) in declarations {
        if !supplied.contains_key(name) {
            let value = declaration
                .default
                .clone()
                .with_context(|| format!("missing workflow input {name:?}"))?;
            supplied.insert(name.clone(), value);
        }
    }
    Ok(supplied)
}

/// Each reference is expanded once. A supplied value is literal prompt data.
pub(super) fn render<'a>(
    source: &str,
    resolve: &impl Fn(&str) -> Result<Cow<'a, str>>,
) -> Result<String> {
    let mut result = String::new();
    let mut remaining = source;
    while let Some((text, tail)) = remaining.split_once("{{") {
        let (value, rest) = if let Some(rest) = tail.strip_prefix("{{") {
            (Cow::Borrowed("{{"), rest)
        } else {
            let (name, rest) = tail
                .split_once("}}")
                .context("unclosed workflow input reference")?;
            super::super::validate_id(name)?;
            (resolve(name)?, rest)
        };
        ensure!(
            result.len() + text.len() + value.len() <= MAX_TEXT_BYTES,
            "expanded workflow text exceeds 16 KiB"
        );
        result.push_str(text);
        result.push_str(&value);
        remaining = rest;
    }
    ensure!(
        result.len() + remaining.len() <= MAX_TEXT_BYTES,
        "workflow text exceeds 16 KiB"
    );
    result.push_str(remaining);
    Ok(result)
}
