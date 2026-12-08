use alsvith_local::{config::AgentScope, engine::Engine};

use super::{Controller, Preset};
use crate::tui::picker::{Choice, Selection};

impl Controller {
    pub(super) fn select_agent(&mut self, name: &str) {
        if !self.preset_idle(Preset::Agent) {
            return;
        }
        let view = self.session();
        if view.engine.agent_name() == name {
            return;
        }
        let mut options = view.options.clone();
        options.profile = Some(view.engine.profile.clone());
        options.agent = Some(name.into());
        options.effort = None;
        self.load_preset(Preset::Agent, options);
    }

    pub(super) fn cycle_agent(&mut self, scope: AgentScope, forward: bool) {
        let engine = &self.session().engine;
        let names = agent_names(engine, scope, false);
        let Some(first) = names.first() else {
            self.set_notice("No agents in this selection".into());
            return;
        };
        let next = match names.iter().position(|name| *name == engine.agent_name()) {
            Some(index) if forward => names.get(index + 1).unwrap_or(first),
            Some(index) => index
                .checked_sub(1)
                .and_then(|index| names.get(index))
                .unwrap_or_else(|| names.last().unwrap_or(first)),
            None if forward => first,
            None => names.last().unwrap_or(first),
        };
        let next = (*next).to_owned();
        self.select_agent(&next);
    }
}

pub(super) fn choices(engine: &Engine, scope: AgentScope, profile_first: bool) -> Vec<Choice> {
    let profile = &engine.config.settings.profiles[&engine.profile];
    agent_names(engine, scope, profile_first)
        .into_iter()
        .map(|name| {
            let in_profile = profile.agent_cycle().any(|entry| entry == name);
            let detail = if name == engine.agent_name() {
                "Current agent"
            } else if name == profile.agent {
                "Profile default"
            } else if in_profile {
                "In this profile"
            } else {
                "Outside this profile"
            };
            Choice {
                primary: name.into(),
                detail: detail.into(),
                select: Selection::Agent {
                    name: name.into(),
                    in_profile,
                },
            }
        })
        .collect()
}

fn agent_names(engine: &Engine, scope: AgentScope, profile_first: bool) -> Vec<&str> {
    let settings = &engine.config.settings;
    let profile = &settings.profiles[&engine.profile];
    let all = settings.agents.keys().map(String::as_str);
    let outside = all
        .clone()
        .filter(|name| !profile.agent_cycle().any(|entry| entry == *name));
    match scope {
        AgentScope::Profile => profile.agent_cycle().collect(),
        AgentScope::All if profile_first => profile.agent_cycle().chain(outside).collect(),
        AgentScope::All => all.collect(),
        AgentScope::Outside => outside.collect(),
    }
}
