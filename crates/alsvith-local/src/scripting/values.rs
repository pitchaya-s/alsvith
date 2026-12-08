use std::{collections::HashSet, ffi::c_void};

use anyhow::{Context, Result, bail, ensure};
use mlua::{Lua, Table, Value as LuaValue};
use serde_json::{Map, Number, Value};

const MAX_VALUES: usize = 65_536;
const MAX_STRING_BYTES: usize = 1024 * 1024;
const MAX_DEPTH: usize = 64;

pub(crate) struct Values {
    array_meta: Table,
}

impl Values {
    pub(crate) fn new(lua: &Lua) -> Result<Self> {
        // Lua's empty table has no array/map distinction. Use a private
        // marker to preserve explicitly empty arrays.
        let array_meta = lua.create_table()?;
        array_meta.set("__metatable", false)?;
        let marker = array_meta.clone();
        let alsvith = lua.create_table()?;
        alsvith.set("null", null())?;
        alsvith.set(
            "array",
            lua.create_function(move |_, table: Table| {
                table.set_metatable(Some(marker.clone()))?;
                Ok(table)
            })?,
        )?;
        lua.globals().set("alsvith", alsvith)?;
        Ok(Self { array_meta })
    }

    pub(crate) fn to_json(&self, value: LuaValue) -> Result<Value> {
        Decoder {
            array_meta: self.array_meta.to_pointer(),
            active: HashSet::new(),
            values: 0,
            strings: 0,
        }
        .value(value, 0)
    }

    pub(crate) fn to_lua(&self, lua: &Lua, value: &Value) -> Result<LuaValue> {
        self.encode(lua, value, 0)
    }

    fn encode(&self, lua: &Lua, value: &Value, depth: usize) -> Result<LuaValue> {
        ensure!(
            depth <= MAX_DEPTH,
            "JSON input exceeds the Lua data depth limit"
        );
        Ok(match value {
            Value::Null => null(),
            Value::Bool(value) => LuaValue::Boolean(*value),
            Value::Number(value) if value.is_i64() => {
                LuaValue::Integer(value.as_i64().context("read JSON integer")?)
            }
            Value::Number(value) => {
                ensure!(
                    !value.is_u64(),
                    "JSON integer is outside Lua's signed range"
                );
                LuaValue::Number(value.as_f64().context("read JSON number")?)
            }
            Value::String(value) => LuaValue::String(lua.create_string(value)?),
            Value::Array(values) => {
                let table = lua.create_table_with_capacity(values.len(), 0)?;
                table.set_metatable(Some(self.array_meta.clone()))?;
                for (index, value) in values.iter().enumerate() {
                    table.raw_set(index + 1, self.encode(lua, value, depth + 1)?)?;
                }
                LuaValue::Table(table)
            }
            Value::Object(values) => {
                let table = lua.create_table_with_capacity(0, values.len())?;
                for (key, value) in values {
                    table.raw_set(key.as_str(), self.encode(lua, value, depth + 1)?)?;
                }
                LuaValue::Table(table)
            }
        })
    }
}

fn null() -> LuaValue {
    LuaValue::LightUserData(mlua::LightUserData(std::ptr::null_mut()))
}

struct Decoder {
    array_meta: *const c_void,
    active: HashSet<*const c_void>,
    values: usize,
    strings: usize,
}

impl Decoder {
    fn value(&mut self, value: LuaValue, depth: usize) -> Result<Value> {
        self.values += 1;
        ensure!(
            depth <= MAX_DEPTH && self.values <= MAX_VALUES,
            "Lua configuration has too many values or levels"
        );
        Ok(match value {
            LuaValue::LightUserData(value) if value.0.is_null() => Value::Null,
            LuaValue::Boolean(value) => Value::Bool(value),
            LuaValue::Integer(value) => Value::Number(value.into()),
            LuaValue::Number(value) => Value::Number(
                Number::from_f64(value).context("Lua settings require finite numbers")?,
            ),
            LuaValue::String(value) => Value::String(self.text(value)?),
            LuaValue::Table(table) => self.table(table, depth)?,
            _ => bail!("unsupported Lua setting type {}", value.type_name()),
        })
    }

    fn text(&mut self, value: mlua::LuaString) -> Result<String> {
        let text = value
            .to_str()
            .context("Lua settings require UTF-8 strings")?;
        self.strings += text.len();
        ensure!(
            self.strings <= MAX_STRING_BYTES,
            "Lua configuration values exceed the string budget"
        );
        Ok(text.to_string())
    }

    fn table(&mut self, table: Table, depth: usize) -> Result<Value> {
        let address = table.to_pointer();
        ensure!(
            self.active.insert(address),
            "Lua configuration contains a cyclic table"
        );
        let marked = table
            .metatable()
            .is_some_and(|meta| meta.to_pointer() == self.array_meta);
        let mut object = Map::new();
        let mut array = Vec::new();
        for pair in table.pairs::<LuaValue, LuaValue>() {
            let (key, value) = pair?;
            match key {
                LuaValue::String(key) => {
                    object.insert(self.text(key)?, self.value(value, depth + 1)?);
                }
                LuaValue::Integer(index) if index > 0 => {
                    array.push((index, self.value(value, depth + 1)?));
                }
                _ => bail!("Lua settings table keys must be strings or positive list indices"),
            }
        }
        self.active.remove(&address);
        if marked || !array.is_empty() {
            ensure!(
                object.is_empty(),
                "Lua settings lists cannot contain named keys"
            );
            array.sort_unstable_by_key(|(index, _)| *index);
            ensure!(
                array
                    .iter()
                    .enumerate()
                    .all(|(offset, (index, _))| *index == offset as i64 + 1),
                "Lua settings lists must use consecutive indices starting at one"
            );
            Ok(Value::Array(
                array.into_iter().map(|(_, value)| value).collect(),
            ))
        } else {
            Ok(Value::Object(object))
        }
    }
}
