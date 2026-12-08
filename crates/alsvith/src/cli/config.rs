use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use alsvith_local::{
    config::{LoadedConfig, Settings, read_text, validate_provider},
    engine::Options,
};
use anyhow::{Context, Result, bail, ensure};
use clap::Subcommand;

use crate::{review_text, safe_text, tui::external};

/// The external editor's draft limit.
const MAX_EDIT_BYTES: usize = 256 * 1024;
const STARTER: &str =
    "-- Alsvith settings. Run `alsvth config defaults` to see every setting.\nreturn {\n}\n";

#[derive(Subcommand)]
pub(crate) enum ConfigCommand {
    /// Validate the selected configuration.
    Check,
    /// Print the complete built-in configuration as Lua.
    Defaults {
        /// Print the built-in settings as JSON for programmatic inspection.
        #[arg(long)]
        json: bool,
    },
    /// Print the effective configuration as Lua.
    Show,
    /// Show a setting and its source.
    Explain { field: String },
    /// Open the configuration in your editor and save it when it is valid.
    Edit {
        /// Start from this file's text, such as an edit that was kept after it failed validation.
        #[arg(long, value_name = "FILE")]
        from: Option<PathBuf>,
    },
    /// Compare effective settings with the defaults or preview a candidate edit.
    Diff {
        /// Preview this Lua file with the active provider registrations.
        candidate: Option<PathBuf>,
        /// Output changed settings as JSON with JSON Pointer paths.
        #[arg(long)]
        json: bool,
    },
}

pub(crate) fn inspect(path: PathBuf, command: ConfigCommand, options: &Options) -> Result<()> {
    let text = render(path, command, options)?;
    let mut output = io::stdout().lock();
    match output
        .write_all(text.as_bytes())
        .and_then(|()| output.flush())
    {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.map_err(Into::into),
    }
}

fn render(path: PathBuf, command: ConfigCommand, options: &Options) -> Result<String> {
    if let ConfigCommand::Defaults { json } = command {
        let defaults = Settings::bundled_defaults()?;
        return if json {
            Ok(serde_json::to_string_pretty(&defaults)? + "\n")
        } else {
            defaults.as_lua()
        };
    }
    let loaded = LoadedConfig::load(path)?;
    let text = match command {
        ConfigCommand::Defaults { .. } | ConfigCommand::Edit { .. } => unreachable!(),
        ConfigCommand::Show => loaded.as_lua()?,
        ConfigCommand::Check => check(&loaded, options)?,
        ConfigCommand::Explain { field } => {
            let (value, source) = loaded.print_value(&field)?;
            let source = source.map_or_else(
                || "built-in defaults or merged table".into(),
                |source| safe_text(&source.display().to_string()),
            );
            format!("{}\nSource: {source}\n", safe_text(&value))
        }
        ConfigCommand::Diff { candidate, json } => diff(&loaded, candidate, json)?,
    };
    Ok(text)
}

/// Resolve the selected profile, agent, policy and provider, as a turn would.
fn check(loaded: &LoadedConfig, options: &Options) -> Result<String> {
    let (name, profile) = loaded.profile(options.profile.as_deref())?;
    let (profile, agent) = loaded
        .settings
        .resolve_agent(profile, options.agent.as_deref())?;
    let (policy, _) = loaded.policy(&profile, options.policy.as_deref())?;
    if !loaded.settings.providers.is_empty() || options.provider.is_some() {
        let (_, provider) = loaded.provider_with_override(
            &profile,
            options.provider.as_deref(),
            options.model.as_deref(),
        )?;
        validate_provider(&provider)?;
        provider.validate_effort(loaded.effort(&agent, options.effort))?;
        agent.budgets.validate(provider.window())?;
    }
    Ok(format!(
        "Configuration valid · profile {} · agent {} · policy {}\n",
        safe_text(&name),
        safe_text(&profile.agent),
        safe_text(
            policy
                .as_deref()
                .unwrap_or_else(|| loaded.policy_label(None))
        )
    ))
}

/// Edit the configuration file, leaving it untouched unless the result is valid.
pub(crate) async fn edit(path: PathBuf, from: Option<PathBuf>, options: &Options) -> Result<()> {
    let saved = if path.try_exists()? {
        Some(read_text(&path, MAX_EDIT_BYTES)?)
    } else {
        None
    };
    let draft = match &from {
        Some(from) => read_text(from, MAX_EDIT_BYTES)?,
        None => saved.clone().unwrap_or_else(|| STARTER.into()),
    };
    // A file that no longer loads is still editable with the editor from the environment.
    let editor = LoadedConfig::load(path.clone())
        .ok()
        .and_then(|loaded| loaded.settings.ui.editor);
    let edited = external::edit(draft, editor, "config.lua").await?;
    if saved.as_deref() == Some(edited.as_str()) {
        println!("No changes to {}", safe_text(&path.display().to_string()));
        return Ok(());
    }
    let published = LoadedConfig::load_edited(path.clone(), &edited)
        .and_then(|loaded| check(&loaded, options))
        .and_then(|summary| {
            publish(&path, &edited, saved.as_deref())?;
            Ok(summary)
        });
    match published {
        Ok(summary) => {
            println!("Saved {}", safe_text(&path.display().to_string()));
            print!("{summary}");
            Ok(())
        }
        Err(error) => {
            let kept = keep(&edited)
                .with_context(|| format!("{error:#}. The edit could not be kept"))?
                .display()
                .to_string();
            bail!(
                "{error:#}\nThe configuration was not changed. Your edit is kept at {kept}\nReopen it with: alsvth config edit --from {kept}"
            )
        }
    }
}

/// Replace the file in one step, through a symlink when the path is one.
fn publish(path: &Path, text: &str, saved: Option<&str>) -> Result<()> {
    let target = if saved.is_some() {
        path.canonicalize()?
    } else {
        std::path::absolute(path)?
    };
    let parent = target
        .parent()
        .context("configuration has no parent directory")?;
    let mut directory = fs::DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    directory
        .create(parent)
        .with_context(|| format!("create {}", parent.display()))?;
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    staged.write_all(text.as_bytes())?;
    if saved.is_some() {
        staged
            .as_file()
            .set_permissions(fs::metadata(&target)?.permissions())?;
    }
    staged.as_file().sync_all()?;
    match saved {
        Some(saved) => {
            ensure!(
                read_text(&target, MAX_EDIT_BYTES).is_ok_and(|current| current == saved),
                "{} changed while it was being edited",
                path.display()
            );
            staged.persist(&target)?;
        }
        None => {
            staged
                .persist_noclobber(&target)
                .with_context(|| format!("create {}", path.display()))?;
        }
    }
    fs::File::open(parent)?.sync_all()?;
    Ok(())
}

/// Keep a rejected edit in a private file so the work is not lost.
fn keep(text: &str) -> Result<PathBuf> {
    let mut file = tempfile::Builder::new()
        .prefix("alsvith-config-")
        .suffix(".lua")
        .tempfile()?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    let (_, path) = file.keep()?;
    Ok(path)
}

fn diff(loaded: &LoadedConfig, candidate: Option<PathBuf>, json: bool) -> Result<String> {
    let changes = if let Some(candidate) = candidate {
        loaded.settings.changes_to(&loaded.preview(candidate)?)?
    } else {
        Settings::bundled_defaults()?.changes_to(&loaded.settings)?
    };
    if json {
        return Ok(serde_json::to_string(&changes)? + "\n");
    }
    if changes.is_empty() {
        return Ok("No settings changes\n".into());
    }
    let mut output = String::new();
    for change in changes {
        writeln!(output, "{}", review_text(&change.path))?;
        for (prefix, value) in [("-", change.before), ("+", change.after)] {
            if let Some(value) = value {
                writeln!(output, "  {prefix} {}", review_text(&value.to_string()))?;
            }
        }
    }
    Ok(output)
}
