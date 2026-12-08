use std::{
    io::IsTerminal,
    path::{Path, PathBuf},
};

use alsvith_local::{
    accounts::google::Accounts,
    config::{OnboardingPrompt::*, ProviderConfig, ProviderKind},
};
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::setup::{
    Connected,
    dialog::{Choice, Console, Dialog},
    save_provider,
};

pub(super) async fn login(
    path: &Path,
    data: &Path,
    no_browser: bool,
    model: Option<&str>,
    client_file: Option<&Path>,
    quota: Option<&str>,
) -> Result<()> {
    let mut ui = Console;
    let client_file = match client_file {
        Some(path) => path.to_path_buf(),
        None => client_path(&mut ui).await?,
    };
    let quota = match quota {
        Some(project) => project.to_owned(),
        None => ui.text(&ui.prompt(GoogleProject), None, false).await?,
    };
    let accounts = Accounts::open(data)?;
    let id = accounts.login(&client_file, &quota, no_browser).await?;
    let connected = select_and_save(
        path,
        &accounts,
        id,
        model,
        std::io::stdin().is_terminal(),
        &mut ui,
    )
    .await?;
    println!(
        "Connected Google project {} · profile {} · {id}",
        crate::safe_text(&quota),
        connected.profile
    );
    Ok(())
}

pub(super) async fn connect(path: &Path, data: &Path, ui: &mut impl Dialog) -> Result<Connected> {
    let client_file = client_path(ui).await?;
    let quota = ui.text(&ui.prompt(GoogleProject), None, false).await?;
    let accounts = Accounts::open(data)?;
    let id = ui
        .wait(
            &ui.prompt(AuthorizeGoogle),
            &ui.prompt(GoogleQuotaHelp),
            accounts.login_browser(&client_file, &quota),
        )
        .await?;
    select_and_save(path, &accounts, id, None, true, ui).await
}

async fn client_path(ui: &mut impl Dialog) -> Result<PathBuf> {
    let value = ui.text(&ui.prompt(GoogleClient), None, false).await?;
    ensure!(
        !value.is_empty(),
        "enter the path to a Desktop OAuth client"
    );
    Ok(PathBuf::from(value))
}

async fn select_and_save(
    path: &Path,
    accounts: &Accounts,
    id: Uuid,
    model: Option<&str>,
    interactive: bool,
    ui: &mut impl Dialog,
) -> Result<Connected> {
    let connection = accounts.connect(id)?;
    let models = ui
        .wait(
            &ui.prompt(LoadGoogleModels),
            connection.quota_project(),
            connection.models(),
        )
        .await?;
    ensure!(
        !models.is_empty(),
        "the Google Cloud project returned no Gemini generation models"
    );
    let selected = if let Some(id) = model {
        models
            .iter()
            .find(|entry| entry.id == id.trim_start_matches("models/"))
            .context("model is unavailable to the Google project")?
    } else {
        ensure!(interactive, "select a Gemini model with --model");
        let choices = models
            .iter()
            .map(|item| Choice::new(item.name.clone(), item.id.clone()))
            .collect::<Vec<_>>();
        &models[ui
            .choose(&ui.prompt(ChooseGoogleModel), &choices, 0)
            .await?]
    };
    let provider = ProviderConfig {
        credential: Some(format!("google_adc:{id}")),
        context_window: selected
            .context_window
            .map(|window| window.clamp(8192, 2_000_000)),
        ..ProviderConfig::new(ProviderKind::Gemini, selected.id.clone())
    };
    let profile = format!("gemini-{}", &id.simple().to_string()[..12]);
    save_provider(path, provider, &profile)
}
