pub(crate) mod values;

use std::{cell::Cell, time::Instant};

use anyhow::Result;
use mlua::{Error, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use tokio_util::sync::CancellationToken;

pub(crate) fn sandbox(max_memory: usize, max_ticks: u32) -> Result<Lua> {
    bounded_lua(max_memory, max_ticks, || Ok(()))
}

pub(crate) fn tool_sandbox(
    max_memory: usize,
    max_ticks: u32,
    deadline: Instant,
    cancel: CancellationToken,
) -> Result<Lua> {
    let lua = bounded_lua(max_memory, max_ticks, move || {
        if cancel.is_cancelled() {
            Err(Error::runtime("Lua tool cancelled"))
        } else if Instant::now() >= deadline {
            Err(Error::runtime("Lua tool reached its time limit"))
        } else {
            Ok(())
        }
    })?;
    let globals = lua.globals();
    for name in ["getmetatable", "setmetatable", "warn"] {
        globals.set(name, Value::Nil)?;
    }
    // Pattern matching runs in native code without the VM instruction hook.
    let string: Table = globals.get("string")?;
    for name in ["find", "match", "gmatch", "gsub"] {
        string.set(name, Value::Nil)?;
    }
    Ok(lua)
}

fn bounded_lua(
    max_memory: usize,
    max_ticks: u32,
    check: impl Fn() -> mlua::Result<()> + Send + 'static,
) -> Result<Lua> {
    let libraries = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    lua.set_memory_limit(max_memory)?;
    let globals = lua.globals();
    for name in [
        "dofile",
        "loadfile",
        "load",
        "require",
        "collectgarbage",
        "print",
        "pcall",
        "xpcall",
    ] {
        globals.set(name, Value::Nil)?;
    }
    let ticks = Cell::new(0);
    lua.set_hook(
        HookTriggers::new().every_nth_instruction(1_000),
        move |_, _| {
            check()?;
            ticks.set(ticks.get() + 1);
            if ticks.get() > max_ticks {
                Err(Error::runtime("Lua instruction limit reached"))
            } else {
                Ok(VmState::Continue)
            }
        },
    )?;
    Ok(lua)
}
