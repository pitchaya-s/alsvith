use alsvith_core::Rule;
use alsvith_local::{config::Policy, engine::Engine};

use crate::tui::picker::{Choice, Selection};

use super::Controller;

pub(super) fn choices(engine: &Engine) -> Vec<Choice> {
    ordered(engine)
        .into_iter()
        .map(|(id, policy)| {
            let current = if engine.policy_id.as_deref() == Some(id) {
                "Current · "
            } else {
                ""
            };
            let primary = policy.display_name(id).to_owned();
            let identifier = if primary == id {
                String::new()
            } else {
                format!(" · {id}")
            };
            Choice {
                primary,
                detail: format!(
                    "{current}Edits {} · Fetch {} · Processes {} · Integrations {}{identifier}",
                    rule_label(policy.workspace_edit),
                    rule_label(policy.public_fetch),
                    rule_label(policy.process),
                    rule_label(policy.integration),
                ),
                select: Selection::Policy(id.into()),
            }
        })
        .collect()
}

fn ordered(engine: &Engine) -> Vec<(&str, &Policy)> {
    let mut policies: Vec<_> = engine
        .config
        .settings
        .policies
        .iter()
        .map(|(name, policy)| (name.as_str(), policy))
        .collect();
    policies.sort_by_key(|(_, policy)| policy.order.unwrap_or(u16::MAX));
    policies
}

impl Controller {
    pub(super) fn cycle_policy(&mut self) {
        let engine = &self.session().engine;
        let policies = ordered(engine);
        let current = engine.policy_id.as_deref();
        let next = policies
            .iter()
            .skip_while(|(id, _)| Some(*id) != current)
            .nth(1)
            .or_else(|| policies.first());
        match next {
            Some((name, _)) if Some(*name) != current => {
                let name = (*name).to_owned();
                self.select_policy(&name);
            }
            None => self.set_notice("No named policies configured".into()),
            _ => {}
        }
    }
}

fn rule_label(rule: Rule) -> &'static str {
    match rule {
        Rule::Allow => "allow",
        Rule::Ask => "ask",
        Rule::Deny => "deny",
    }
}
