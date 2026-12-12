use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};

use super::{ProviderConfig, Settings, defaults, validate_provider};

impl Settings {
    pub fn bundled_defaults() -> Result<Self> {
        let mut defaults = defaults::bundled()?;
        super::inheritance::resolve_presets(&mut defaults, &mut Default::default())?;
        serde_json::from_value(defaults).context("read bundled settings")
    }

    pub fn as_lua(&self) -> Result<String> {
        super::lua::serialize(self)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.workspace.list_scope != super::ListScope::Session,
            "workspace.list_scope must be workspace or global"
        );
        self.ui.presentation.validate()?;
        self.ui.onboarding.validate()?;
        self.ui.picker.validate()?;
        self.ui.shell.validate()?;
        self.ui.paste.validate()?;
        self.ui.mentions.validate()?;
        self.ui.diff.validate()?;
        self.ui.find.validate()?;
        self.skills.validate()?;
        self.prompt_files.validate()?;
        super::language_servers::validate(&self.language_servers)?;
        ensure!(
            self.custom_tools.len() <= 32,
            "configure at most 32 Lua tools"
        );
        for name in self.custom_tools.keys() {
            validate_id(name)?;
            ensure!(
                name.len() <= 60,
                "Lua tool identifier {name:?} exceeds 60 bytes"
            );
        }
        ensure!(
            (1..=8).contains(&self.execution.concurrent_turns),
            "execution.concurrent_turns must be from 1 to 8"
        );
        ensure!(
            (1..=128).contains(&self.execution.queued_requests_per_session),
            "execution.queued_requests_per_session must be from 1 to 128"
        );
        ensure!(
            self.execution.planning.instructions.len() <= 64 * 1024,
            "execution.planning.instructions must fit within 64 KiB"
        );
        ensure!(
            self.execution.planning.revision_instructions.len() <= 64 * 1024,
            "execution.planning.revision_instructions must fit within 64 KiB"
        );
        let apply = &self.execution.planning.apply_prompt;
        ensure!(
            !apply.trim().is_empty() && apply.len() <= 64 * 1024,
            "execution.planning.apply_prompt must contain text and fit within 64 KiB"
        );
        self.workspace.validate()?;
        self.web_search.validate()?;
        self.execution.process.validate()?;
        self.execution.checks.validate()?;
        ensure!(
            self.profiles.contains_key(&self.defaults.profile),
            "default profile does not exist"
        );
        for (name, provider) in &self.providers {
            validate_id(name)?;
            validate_provider(provider).with_context(|| format!("provider {name:?}"))?;
            for fallback in &provider.fallback {
                ensure!(
                    fallback != name,
                    "provider {name:?} names itself as a fallback"
                );
                let entry = self.providers.get(fallback).with_context(|| {
                    format!("provider {name:?} falls back to unknown provider {fallback:?}")
                })?;
                ensure!(
                    !provider.calls_tools() || entry.calls_tools(),
                    "provider {name:?} calls tools, and its fallback {fallback:?} cannot"
                );
            }
        }
        if let Some(policy) = &self.defaults.policy {
            ensure!(
                self.policies.contains_key(policy),
                "default policy {policy:?} does not exist"
            );
        }
        for (name, policy) in &self.policies {
            validate_id(name)?;
            super::policy::validate(policy).with_context(|| format!("policy {name:?}"))?;
        }
        super::extensions::validate_servers(&self.mcp)?;
        for (name, agent) in &self.agents {
            validate_id(name)?;
            agent
                .context
                .validate()
                .with_context(|| format!("agent {name:?} context"))?;
            ensure!(
                agent.instructions.len() <= 32 * 1024,
                "agent {name:?} instructions exceed the size limit"
            );
            agent
                .budgets
                .validate(32_768)
                .with_context(|| format!("agent {name:?}"))?;
            if let Some(delegation) = &agent.delegation {
                delegation
                    .validate(&self.profiles, agent.budgets, 32_768)
                    .with_context(|| format!("agent {name:?} delegation"))?;
            }
        }
        for (name, profile) in &self.profiles {
            validate_id(name)?;
            let listed: BTreeSet<_> = profile.agents.iter().collect();
            ensure!(
                listed.len() == profile.agents.len(),
                "profile {name:?} repeats an agent in its cycle"
            );
            for agent in profile.agent_cycle() {
                ensure!(
                    self.agents.contains_key(agent),
                    "profile {name:?} references unknown agent {agent:?}"
                );
            }
            let extensions = self
                .extensions(profile)
                .with_context(|| format!("profile {name:?}"))?;
            extensions
                .skills
                .validate()
                .with_context(|| format!("profile {name:?}"))?;
            super::extensions::validate_servers(&extensions.mcp)
                .with_context(|| format!("profile {name:?}"))?;
            if let Some(policy) = &profile.policy {
                ensure!(
                    self.policies.contains_key(policy),
                    "profile {name:?} references unknown policy {policy:?}"
                );
            }
            let provider = profile
                .provider
                .as_ref()
                .map(|id| {
                    self.providers.get(id).with_context(|| {
                        format!("profile {name:?} references unknown provider {id:?}")
                    })
                })
                .transpose()?;
            let window = provider.map_or(32_768, ProviderConfig::window);
            for agent in std::iter::once(&profile.agent).chain(
                profile
                    .agent_overrides
                    .keys()
                    .filter(|id| *id != &profile.agent),
            ) {
                let (effective, settings) = self
                    .resolve_agent(profile.clone(), Some(agent))
                    .with_context(|| format!("profile {name:?} agent {agent:?}"))?;
                if let Some(policy) = &effective.policy {
                    ensure!(
                        self.policies.contains_key(policy),
                        "profile {name:?} agent {agent:?} references unknown policy {policy:?}"
                    );
                }
                settings
                    .context
                    .validate()
                    .with_context(|| format!("profile {name:?} agent {agent:?} context"))?;
                ensure!(
                    settings.instructions.len() <= 32 * 1024,
                    "profile {name:?} agent {agent:?} instructions exceed the size limit"
                );
                settings
                    .budgets
                    .validate(window)
                    .with_context(|| format!("profile {name:?} agent {agent:?}"))?;
                if let Some(delegation) = &settings.delegation {
                    delegation
                        .validate(&self.profiles, settings.budgets, window)
                        .with_context(|| format!("profile {name:?} agent {agent:?} delegation"))?;
                }
            }
            if let Some(tools) = &profile.tools {
                tools
                    .validate(|name| {
                        crate::tools::known_tool(name)
                            || crate::tools::lua_tool_id(name)
                                .is_some_and(|id| self.custom_tools.contains_key(id))
                            || crate::mcp::scoped_parts(name)
                                .is_some_and(|(server, _)| extensions.mcp.contains_key(server))
                    })
                    .with_context(|| format!("profile {name:?}"))?;
            }
        }
        let mut command_names = BTreeSet::new();
        ensure!(self.ui.hooks.len() <= 32, "configure at most 32 UI hooks");
        for hook in &self.ui.hooks {
            hook.validate()?;
            ensure!(
                hook.profile
                    .as_ref()
                    .is_none_or(|name| self.profiles.contains_key(name)),
                "UI hook references an unknown profile"
            );
        }
        for (name, action) in &self.ui.actions {
            validate_id(name)?;
            ensure!(
                self.ui.keys.action_exists(&action.action),
                "unknown UI action {:?}",
                action.action
            );
            if let Some(args) = &action.args {
                args.validate(&action.action)
                    .with_context(|| format!("UI action {name:?}"))?;
            }
            ensure!(
                !action.label.trim().is_empty()
                    && action.label.len() <= 256
                    && !action.label.chars().any(char::is_control),
                "invalid label for UI action {name:?}"
            );
            for alias in std::iter::once(name).chain(&action.aliases) {
                validate_id(alias)?;
                if action.enabled {
                    ensure!(
                        command_names.insert(alias),
                        "duplicate action or alias {alias:?}"
                    );
                }
            }
        }
        for (name, command) in &self.commands {
            validate_id(name)?;
            for alias in std::iter::once(name).chain(&command.aliases) {
                validate_id(alias)?;
                ensure!(
                    command_names.insert(alias),
                    "duplicate or reserved command name {alias:?}"
                );
            }
            match (
                command.kind.as_str(),
                &command.skill,
                &command.prompt,
                &command.workflow,
            ) {
                ("skill", Some(skill), None, None) => {
                    super::skills::Selector::parse(skill).map(|_| ())?
                }
                ("prompt", None, Some(prompt), None) if !prompt.trim().is_empty() => {}
                ("workflow", None, None, Some(workflow))
                    if matches!(
                        self.workflows.get(workflow),
                        Some(super::Workflow::Conversation(_))
                    ) => {}
                ("workflow", None, None, Some(workflow))
                    if self.workflows.contains_key(workflow) =>
                {
                    bail!("start task graph {workflow:?} with alsvth workflows start")
                }
                _ => bail!("command {name:?} must define one prompt, skill or workflow"),
            }
        }
        for (id, workflow) in &self.workflows {
            validate_id(id)?;
            workflow
                .validate(&self.profiles)
                .with_context(|| format!("workflow {id:?}"))?;
        }
        for (id, schedule) in &self.schedules {
            validate_id(id)?;
            schedule
                .validate(&self.workflows)
                .with_context(|| format!("schedule {id:?}"))?;
        }
        super::layout::validate(&self.ui)?;
        ensure!(
            matches!(self.ui.input.as_str(), "standard" | "vim"),
            "unknown editor input mode"
        );
        if let Some(argv) = self.ui.editor.as_ref() {
            ensure!(
                (1..=32).contains(&argv.len())
                    && !argv[0].trim().is_empty()
                    && argv
                        .iter()
                        .all(|arg| arg.len() <= 4096 && !arg.chars().any(char::is_control)),
                "ui.editor requires a bounded executable and arguments"
            );
        }
        self.ui.validate_dimensions()?;
        self.ui.displays.validate(self)?;
        ensure!(
            matches!(
                self.notifications.completion.as_str(),
                "status" | "bell" | "none"
            ),
            "unknown completion notification mode"
        );
        self.notifications.unfocused.validate()?;
        self.ui.status.validate()?;
        for name in self.ui.tools.keys() {
            ensure!(
                name == "default"
                    || crate::tools::known_tool(name)
                    || crate::tools::lua_tool_id(name)
                        .is_some_and(|id| self.custom_tools.contains_key(id))
                    || crate::mcp::scoped_parts(name)
                        .is_some_and(|(server, _)| crate::mcp::validate_server_id(server).is_ok()),
                "unknown tool rendering target {name:?}"
            );
        }
        ensure!(
            self.has_theme(&self.ui.theme),
            "unknown UI theme {}",
            self.ui.theme
        );
        for (name, theme) in &self.themes {
            validate_id(name)?;
            ensure!(
                !super::BUILTIN_THEMES.contains(&name.as_str()),
                "theme {name:?} is built in and cannot be redefined"
            );
            ensure!(
                theme.label.as_ref().is_none_or(|label| {
                    (1..=80).contains(&label.chars().count())
                        && !label.chars().any(char::is_control)
                }),
                "themes.{name}.label needs 1 to 80 characters on one line"
            );
            for color in [&theme.accent, &theme.muted, &theme.warning, &theme.success]
                .into_iter()
                .flatten()
            {
                ensure!(
                    matches!(
                        color.as_str(),
                        "cyan" | "blue" | "green" | "magenta" | "yellow" | "white"
                    ) || color
                        .strip_prefix('#')
                        .is_some_and(|hex| hex.len() == 6
                            && hex.bytes().all(|value| value.is_ascii_hexdigit())),
                    "unsupported theme color {color:?}"
                );
            }
            for (field, color) in [
                ("panel_background", &theme.panel_background),
                ("panel_foreground", &theme.panel_foreground),
                ("diff_added_background", &theme.diff_added_background),
                ("diff_removed_background", &theme.diff_removed_background),
            ] {
                ensure!(
                    color
                        .as_deref()
                        .is_none_or(super::presentation::valid_literal_color),
                    "themes.{name}.{field} has invalid color {color:?}"
                );
            }
        }
        self.ui.keys.validate(&command_names)
    }
}

pub fn validate_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id.len() <= 80
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "invalid identifier {id:?}"
    );
    Ok(())
}
