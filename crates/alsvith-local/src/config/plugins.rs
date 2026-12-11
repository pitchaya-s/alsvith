//! Plugins: directories that add agents, commands, MCP servers, Lua tools, language servers,
//! workflows, themes and skills to the settings.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{list, lua, merge, read_text, record_sources, resolve_prompt_files, validate_id};

/// The file that makes a directory a plugin.
pub const PLUGIN_FILE: &str = "plugin.lua";
/// The directory beside the main configuration file that holds installed plugins.
pub const PLUGIN_DIRECTORY: &str = "plugins";
const MAX_PLUGIN_BYTES: usize = 256 * 1024;
const MAX_PLUGINS: usize = 64;
const MAX_PLUGIN_PATHS: usize = 16;
/// The settings tables a plugin may add entries to. Providers, policies, profiles and
/// schedules stay with the user, so a plugin cannot change what runs unasked or what is allowed.
const SECTIONS: [&str; 7] = [
    "agents",
    "commands",
    "custom_tools",
    "language_servers",
    "mcp",
    "themes",
    "workflows",
];

/// The `plugins` settings table.
#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct PluginSettings {
    /// Plugins to leave out, by name.
    #[serde(deserialize_with = "list")]
    pub disabled: Vec<String>,
    /// More plugin directories to load, such as a plugin under development.
    #[serde(deserialize_with = "list")]
    pub paths: Vec<PathBuf>,
}

impl PluginSettings {
    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.disabled.len() <= MAX_PLUGINS,
            "plugins.disabled names at most {MAX_PLUGINS} plugins"
        );
        for name in &self.disabled {
            validate_id(name).context("plugins.disabled names plugins by their directory name")?;
        }
        ensure!(
            self.paths.len() <= MAX_PLUGIN_PATHS,
            "plugins.paths lists at most {MAX_PLUGIN_PATHS} directories"
        );
        Ok(())
    }
}

/// A plugin found beside the configuration or through `plugins.paths`.
#[derive(Clone, Debug, Serialize)]
pub struct Plugin {
    pub name: String,
    pub root: PathBuf,
    /// Whether the plugin lives in the configuration's `plugins` directory, where
    /// `alsvth plugins` manages it, rather than in a directory that `plugins.paths` names.
    pub installed: bool,
    pub enabled: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The settings entries the plugin adds, such as `agents.reviewer`.
    pub provides: Vec<String>,
    /// Whether the plugin has a `skills` directory.
    pub skills: bool,
}

impl Plugin {
    /// The directory of skill packages that the plugin brings.
    pub fn skills_directory(&self) -> Option<PathBuf> {
        self.skills.then(|| self.root.join("skills"))
    }

    /// The directory of Markdown prompt files that the plugin brings.
    pub fn commands_directory(&self) -> Option<PathBuf> {
        let directory = self.root.join("commands");
        directory.is_dir().then_some(directory)
    }
}

/// The plugins and the settings that the enabled ones add, before the user's own file.
pub(super) struct PluginLayer {
    pub plugins: Vec<Plugin>,
    pub value: Value,
}

/// Reads every plugin and gathers the settings of the enabled ones.
///
/// `shipped` holds the settings before any plugin, so that a plugin cannot replace a shipped
/// entry. Two enabled plugins cannot define the same entry either. `sources` already holds the
/// user's own values, which keep their origin.
pub(super) fn load(
    config_root: &Path,
    settings: &PluginSettings,
    shipped: &Value,
    sources: &mut BTreeMap<String, PathBuf>,
    revisions: &mut BTreeMap<PathBuf, Option<[u8; 32]>>,
) -> Result<PluginLayer> {
    settings.validate()?;
    let mut value = Value::Object(Map::new());
    let mut owners = BTreeMap::<String, String>::new();
    let mut plugins = Vec::new();
    for (name, root, installed) in discover(config_root, settings)? {
        let enabled = !settings.disabled.contains(&name);
        let file = root.join(PLUGIN_FILE);
        let text = read_text(&file, MAX_PLUGIN_BYTES)?;
        revisions.insert(file.clone(), Some(Sha256::digest(text.as_bytes()).into()));
        let read = || -> Result<_> {
            let mut table: Map<String, Value> = lua::read(&text, &file.to_string_lossy())?;
            let (description, version) = metadata(&mut table)?;
            let provides = entries(&table, shipped)?;
            resolve_paths(&mut table, &root)?;
            Ok((table, description, version, provides))
        };
        let (table, description, version, provides) =
            read().with_context(|| format!("load plugin {name}"))?;
        if enabled {
            for entry in &provides {
                if let Some(other) = owners.insert(entry.clone(), name.clone()) {
                    bail!("plugins {other} and {name} both define {entry}");
                }
            }
            let own = Value::Object(table);
            // The user's file is read first and its values win, so a plugin names only the
            // values that the user leaves to it.
            let mut origins = BTreeMap::new();
            record_sources(&own, "", &file, &mut origins);
            for (key, origin) in origins {
                sources.entry(key).or_insert(origin);
            }
            merge(&mut value, own);
        }
        plugins.push(Plugin {
            skills: root.join("skills").is_dir(),
            name,
            root,
            installed,
            enabled,
            description,
            version,
            provides,
        });
    }
    Ok(PluginLayer { plugins, value })
}

/// Finds plugin directories: installed ones in name order, then those `plugins.paths` names.
fn discover(config_root: &Path, settings: &PluginSettings) -> Result<Vec<(String, PathBuf, bool)>> {
    let mut found = Vec::new();
    let installed = config_root.join(PLUGIN_DIRECTORY);
    if installed.is_dir() {
        let mut names = Vec::new();
        for entry in
            fs::read_dir(&installed).with_context(|| format!("read {}", installed.display()))?
        {
            let entry = entry?;
            // Hidden entries hold plugins that are still being installed.
            if let Some(name) = entry.file_name().to_str()
                && !name.starts_with('.')
                && entry.path().join(PLUGIN_FILE).is_file()
            {
                names.push(name.to_owned());
            }
        }
        names.sort();
        for name in names {
            validate_id(&name)
                .with_context(|| format!("{} is not a valid plugin name", name.escape_debug()))?;
            found.push((name.clone(), installed.join(&name), true));
        }
    }
    for path in &settings.paths {
        let path = expand_home(path)?;
        let root = config_root.join(path);
        ensure!(
            root.join(PLUGIN_FILE).is_file(),
            "plugin directory {} has no {PLUGIN_FILE}",
            root.display()
        );
        let root = root.canonicalize()?;
        let name = root
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| validate_id(name).is_ok())
            .with_context(|| format!("{} is not a valid plugin name", root.display()))?
            .to_owned();
        found.push((name, root, false));
    }
    for (index, (name, root, _)) in found.iter().enumerate() {
        if let Some((_, other, _)) = found[..index].iter().find(|(prior, ..)| prior == name) {
            bail!(
                "two plugins are named {name}: {} and {}",
                other.display(),
                root.display()
            );
        }
    }
    ensure!(
        found.len() <= MAX_PLUGINS,
        "at most {MAX_PLUGINS} plugins can be loaded"
    );
    Ok(found)
}

/// Takes the plugin's description and version out of its table.
fn metadata(table: &mut Map<String, Value>) -> Result<(String, Option<String>)> {
    let description = match table.remove("description") {
        None => String::new(),
        Some(Value::String(text)) => text,
        Some(_) => bail!("description must be text"),
    };
    ensure!(
        description.chars().count() <= 200 && !description.chars().any(char::is_control),
        "description needs up to 200 characters on one line"
    );
    let version = match table.remove("version") {
        None => None,
        Some(Value::String(text)) => Some(text),
        Some(_) => bail!("version must be text"),
    };
    ensure!(
        version.as_deref().is_none_or(|version| {
            (1..=32).contains(&version.len())
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-+_".contains(&byte))
        }),
        "version needs 1 to 32 letters, digits, '.', '-', '+' or '_'"
    );
    Ok((description, version))
}

/// The entries the plugin defines, after checking that it adds only to the tables it may and
/// replaces nothing that Alsvith ships.
fn entries(table: &Map<String, Value>, shipped: &Value) -> Result<Vec<String>> {
    let mut entries = Vec::new();
    for (section, value) in table {
        ensure!(
            SECTIONS.contains(&section.as_str()),
            "a plugin cannot set {section}. It adds to {}",
            SECTIONS.join(", ")
        );
        let Value::Object(named) = value else {
            bail!("{section} must be a table of named entries");
        };
        for name in named.keys() {
            let entry = format!("{section}.{name}");
            ensure!(
                shipped.get(section).and_then(|own| own.get(name)).is_none(),
                "a plugin cannot replace the shipped {entry}"
            );
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// Resolves the paths a plugin names against its own directory.
fn resolve_paths(table: &mut Map<String, Value>, root: &Path) -> Result<()> {
    if let Some(agents) = table.get_mut("agents").and_then(Value::as_object_mut) {
        resolve_prompt_files(agents, root, root)?;
    }
    if let Some(servers) = table.get_mut("mcp").and_then(Value::as_object_mut) {
        for server in servers.values_mut().filter_map(Value::as_object_mut) {
            if let Some(Value::String(cwd)) = server.get_mut("cwd") {
                let path = Path::new(cwd.as_str());
                if path.is_relative() {
                    *cwd = root.join(path).to_string_lossy().into_owned();
                }
            }
        }
    }
    Ok(())
}

fn expand_home(path: &Path) -> Result<PathBuf> {
    match path.strip_prefix("~") {
        Ok(rest) => Ok(env::home_dir()
            .context("home directory is unavailable")?
            .join(rest)),
        Err(_) => Ok(path.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn plugin(root: &Path, name: &str, lua: &str) -> PathBuf {
        let directory = root.join(PLUGIN_DIRECTORY).join(name);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join(PLUGIN_FILE), lua).unwrap();
        directory
    }

    fn layer(root: &Path, settings: &PluginSettings) -> Result<PluginLayer> {
        let shipped = json!({"agents": {"general": {}}, "commands": {"review": {}}});
        load(
            root,
            settings,
            &shipped,
            &mut BTreeMap::new(),
            &mut BTreeMap::new(),
        )
    }

    #[test]
    fn enabled_plugins_add_new_entries_in_name_order() {
        let root = tempfile::tempdir().unwrap();
        let review = plugin(
            root.path(),
            "review-kit",
            r#"return {
                description = "Review helpers",
                version = "1.2.0",
                agents = { reviewer = { system_prompt_file = "prompts/reviewer.md" } },
                mcp = { tracker = { command = { "./tracker" }, cwd = "bin" } },
            }"#,
        );
        fs::create_dir_all(review.join("prompts")).unwrap();
        fs::write(review.join("prompts/reviewer.md"), "Review.").unwrap();
        fs::create_dir_all(review.join("skills")).unwrap();
        plugin(
            root.path(),
            "docs-kit",
            r#"return { commands = { docs = { kind = "prompt", prompt = "Write docs." } } }"#,
        );
        fs::create_dir_all(root.path().join("plugins/.staging")).unwrap();

        let loaded = layer(root.path(), &PluginSettings::default()).unwrap();
        let names: Vec<_> = loaded.plugins.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["docs-kit", "review-kit"]);
        let review_kit = &loaded.plugins[1];
        assert_eq!(review_kit.description, "Review helpers");
        assert_eq!(review_kit.version.as_deref(), Some("1.2.0"));
        assert_eq!(review_kit.provides, ["agents.reviewer", "mcp.tracker"]);
        assert_eq!(review_kit.skills_directory(), Some(review.join("skills")));
        let prompt = loaded.value["agents"]["reviewer"]["system_prompt_file"]
            .as_str()
            .unwrap();
        assert!(prompt.ends_with("prompts/reviewer.md"), "{prompt}");
        assert_eq!(
            loaded.value["mcp"]["tracker"]["cwd"],
            review.join("bin").to_string_lossy().as_ref()
        );
        assert_eq!(loaded.value["commands"]["docs"]["prompt"], "Write docs.");

        let disabled = PluginSettings {
            disabled: vec!["review-kit".into()],
            ..PluginSettings::default()
        };
        let loaded = layer(root.path(), &disabled).unwrap();
        assert!(!loaded.plugins[1].enabled);
        assert!(loaded.value.get("agents").is_none());
    }

    #[test]
    fn a_plugin_adds_only_new_entries_to_the_tables_it_may_change() {
        let root = tempfile::tempdir().unwrap();
        let error = |lua: &str| {
            let root = tempfile::tempdir().unwrap();
            plugin(root.path(), "kit", lua);
            format!(
                "{:#}",
                layer(root.path(), &PluginSettings::default())
                    .err()
                    .unwrap()
            )
        };
        let message = error(r#"return { policies = { open = {} } }"#);
        assert!(
            message.contains("a plugin cannot set policies"),
            "{message}"
        );
        let message = error(r#"return { agents = { general = { instructions = "x" } } }"#);
        assert!(
            message.contains("cannot replace the shipped agents.general"),
            "{message}"
        );
        let message =
            error(r#"return { agents = { reviewer = { system_prompt_file = "../x.md" } } }"#);
        assert!(message.contains("load plugin kit"), "{message}");
        let message = error(r#"return { version = "1 0" }"#);
        assert!(message.contains("version needs"), "{message}");

        plugin(root.path(), "one", r#"return { agents = { helper = {} } }"#);
        plugin(root.path(), "two", r#"return { agents = { helper = {} } }"#);
        let message = format!(
            "{:#}",
            layer(root.path(), &PluginSettings::default())
                .err()
                .unwrap()
        );
        assert_eq!(message, "plugins one and two both define agents.helper");
        let one_off = PluginSettings {
            disabled: vec!["one".into()],
            ..PluginSettings::default()
        };
        assert!(layer(root.path(), &one_off).is_ok());
    }

    #[test]
    fn a_listed_directory_loads_as_a_plugin_named_after_it() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let development = outside.path().join("lint-kit");
        fs::create_dir_all(&development).unwrap();
        fs::write(
            development.join(PLUGIN_FILE),
            r#"return { themes = { dusk = {} } }"#,
        )
        .unwrap();
        let settings = PluginSettings {
            paths: vec![development.clone()],
            ..PluginSettings::default()
        };
        let loaded = layer(root.path(), &settings).unwrap();
        assert_eq!(loaded.plugins[0].name, "lint-kit");
        assert!(!loaded.plugins[0].installed);
        assert_eq!(loaded.plugins[0].provides, ["themes.dusk"]);

        plugin(root.path(), "lint-kit", "return {}");
        let message = layer(root.path(), &settings).err().unwrap().to_string();
        assert!(
            message.starts_with("two plugins are named lint-kit"),
            "{message}"
        );
        let missing = PluginSettings {
            paths: vec![outside.path().join("absent")],
            ..PluginSettings::default()
        };
        let message = layer(root.path(), &missing).err().unwrap().to_string();
        assert!(message.ends_with("has no plugin.lua"), "{message}");
    }
}
