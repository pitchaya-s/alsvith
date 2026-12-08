mod api;
pub(crate) mod dialog;

pub(crate) use api::{api_provider, api_provider_with};

use std::{
    fs::{self, OpenOptions},
    io::{self, IsTerminal, Write},
    path::Path,
};

use alsvith_local::config::{
    LoadedConfig, ManagedConnections, ProviderConfig, connections_path, read_text,
};
use anyhow::{Context, Result, ensure};

use crate::auth;

pub(crate) async fn run(path: &Path, data: &Path) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "interactive setup needs a terminal. Use a Lua configuration file for scripted setup"
    );
    let configured = LoadedConfig::load(path.to_path_buf())?;
    ensure!(
        configured.settings.providers.is_empty(),
        "providers are already configured in {}",
        path.display()
    );
    let providers = auth::methods();
    eprintln!("Choose a model provider");
    for (index, provider) in providers.iter().enumerate() {
        eprintln!("  {}  {}", index + 1, provider.label());
    }
    let answer = ask("Provider [1]")?;
    let index: usize = if answer.is_empty() {
        1
    } else {
        answer.parse().context("enter a provider number")?
    };
    let method = index
        .checked_sub(1)
        .and_then(|index| providers.get(index).copied())
        .context("unknown provider number")?;
    auth::connect(path, data, method, &mut dialog::Console).await?;
    eprintln!("Saved provider settings to {}", path.display());
    Ok(())
}

pub(crate) struct Connected {
    pub provider: String,
    pub profile: String,
}

pub(crate) fn save_provider(
    path: &Path,
    provider: ProviderConfig,
    preferred: &str,
) -> Result<Connected> {
    use alsvith_local::config::{validate_id, validate_provider};

    validate_provider(&provider)?;
    validate_id(preferred)?;
    let path = if path.try_exists()? {
        path.canonicalize()?
    } else {
        path.to_path_buf()
    };
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(parent.join(".alsvith-config.lock"))?;
    lock.try_lock()
        .context("another process is saving Alsvith configuration")?;

    let loaded = LoadedConfig::load(path.clone())?;
    let settings = &loaded.settings;
    let prefix = format!("{preferred}-");
    if let Some((profile, id)) = settings.profiles.iter().find_map(|(name, profile)| {
        let id = profile.provider.as_deref()?;
        ((id == preferred || id.starts_with(&prefix))
            && settings.providers.get(id) == Some(&provider))
        .then_some((name, id))
    }) {
        return Ok(Connected {
            provider: id.into(),
            profile: profile.clone(),
        });
    }
    let available =
        |id: &str| !settings.providers.contains_key(id) && !settings.profiles.contains_key(id);
    let id = if available(preferred) {
        preferred.to_owned()
    } else {
        (2..=10_000)
            .map(|number| format!("{preferred}-{number}"))
            .find(|id| available(id))
            .context("all provider names with this prefix are in use")?
    };
    let profile = if settings.providers.is_empty() {
        settings.defaults.profile.clone()
    } else {
        id.clone()
    };
    let mut effective = settings.clone();
    effective.providers.insert(id.clone(), provider.clone());
    effective
        .profiles
        .entry(profile.clone())
        .or_default()
        .provider = Some(id.clone());
    effective
        .validate()
        .context("validate the new connection settings")?;

    let destination = connections_path(&path);
    let before = if destination.try_exists()? {
        Some(read_text(&destination, 1024 * 1024)?)
    } else {
        None
    };
    let mut installed: ManagedConnections = before
        .as_deref()
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    installed.providers.insert(id.clone(), provider);
    installed.profiles.insert(profile.clone(), id.clone());
    let mut staged = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut staged, &installed)?;
    writeln!(staged)?;
    staged.as_file().sync_all()?;

    if !path.try_exists()? {
        let mut initial = tempfile::NamedTempFile::new_in(parent)?;
        writeln!(
            initial,
            "-- Alsvith settings. Provider setup saves connections separately.\nreturn {{}}"
        )?;
        initial.as_file().sync_all()?;
        initial
            .persist_noclobber(&path)
            .context("create Lua configuration")?;
    }
    if let Some(before) = before {
        ensure!(
            read_text(&destination, 1024 * 1024)? == before,
            "installed connections changed during setup"
        );
        staged
            .persist(&destination)
            .context("publish installed connections")?;
    } else {
        staged
            .persist_noclobber(&destination)
            .context("publish installed connections")?;
    }

    Ok(Connected {
        provider: id,
        profile,
    })
}

pub(crate) fn ask(prompt: &str) -> Result<String> {
    eprint!("{prompt}: ");
    io::stderr().flush()?;
    let mut input = String::new();
    ensure!(io::stdin().read_line(&mut input)? > 0, "setup cancelled");
    Ok(input.trim().to_owned())
}
