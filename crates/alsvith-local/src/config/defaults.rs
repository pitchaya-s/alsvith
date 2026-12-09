use anyhow::Result;
use serde_json::Value;

use super::lua::evaluate;

const PROFILES: &str = include_str!("../../defaults/profiles.lua");
const TERMINAL: &str = include_str!("../../defaults/terminal.lua");
const SKILLS: &str = include_str!("../../defaults/skills.lua");
const COMMANDS: &str = include_str!("../../defaults/commands.lua");

pub(super) fn bundled() -> Result<Value> {
    let mut value = evaluate(PROFILES, "bundled profiles")?;
    for (source, name) in [
        (TERMINAL, "bundled terminal settings"),
        (SKILLS, "bundled skill discovery"),
        (COMMANDS, "bundled commands"),
        (super::onboarding::DEFAULT_ONBOARDING, "bundled onboarding"),
        (
            super::presentation::DEFAULT_PRESENTATION_LUA,
            "bundled presentation",
        ),
    ] {
        super::merge(&mut value, evaluate(source, name)?);
    }
    Ok(value)
}
