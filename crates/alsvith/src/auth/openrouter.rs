use std::path::Path;

use alsvith_local::{
    accounts::openrouter::Accounts,
    config::{OnboardingPrompt::*, ProviderConfig, ProviderKind},
};
use anyhow::{Context, Result};
use uuid::Uuid;

use crate::setup::{
    Connected,
    dialog::{Choice, Console, Dialog},
    save_provider,
};

const AUTO: &str = "openrouter/auto";

pub(super) async fn login(
    path: &Path,
    data: &Path,
    no_browser: bool,
    device: bool,
    model: Option<&str>,
) -> Result<()> {
    let (connected, id) = configure(path, data, no_browser, device, model, &mut Console).await?;
    println!(
        "Connected OpenRouter · profile {} · {id}",
        connected.profile
    );
    Ok(())
}

pub(super) async fn configure(
    path: &Path,
    data: &Path,
    no_browser: bool,
    device: bool,
    model: Option<&str>,
    ui: &mut impl Dialog,
) -> Result<(Connected, Uuid)> {
    let accounts = Accounts::open(data)?;
    let mut sign_in = accounts.start()?;
    let id = if device {
        let url = sign_in.url().to_string();
        let code = ui
            .text(&format!("{}\n{url}", ui.prompt(OpenrouterCode)), None, true)
            .await?;
        ui.wait(
            &ui.prompt(OpenrouterConnecting),
            "",
            sign_in.exchange(code.trim()),
        )
        .await?
    } else {
        let listener = sign_in.listen().await?;
        let detail = super::browser_instructions(sign_in.url().as_str(), no_browser, ui);
        ui.wait(
            &ui.prompt(AuthorizeOpenrouter),
            &detail,
            sign_in.wait(listener),
        )
        .await?
    };
    let connection = accounts.connect(id)?;
    let catalog = ui
        .wait(&ui.prompt(LoadOpenrouterModels), "", connection.models())
        .await;
    let (model, window) = match catalog {
        Ok(models) => {
            let rows = models
                .into_iter()
                .filter(|item| item.context_window.is_none_or(|window| window >= 8192));
            let entries = std::iter::once((AUTO.into(), ui.prompt(OpenrouterAuto), None))
                .chain(
                    rows.filter(|item| item.id != AUTO)
                        .map(|item| (item.id, item.name, item.context_window)),
                )
                .collect::<Vec<_>>();
            let entry = if let Some(model) = model {
                entries
                    .iter()
                    .find(|(id, _, _)| id == model)
                    .context("model is missing from the OpenRouter tool-capable catalog")?
            } else {
                let options = entries
                    .iter()
                    .map(|(id, name, _)| Choice::new(name.clone(), id.clone()))
                    .collect::<Vec<_>>();
                &entries[ui
                    .choose(&ui.prompt(ChooseOpenrouterModel), &options, 0)
                    .await?]
            };
            (entry.0.clone(), entry.2)
        }
        Err(error) if error.is::<crate::setup::dialog::Cancelled>() => return Err(error),
        Err(_) => {
            let model = match model {
                Some(model) => super::checked_model_id(model)?.to_owned(),
                None => {
                    ui.text(&ui.prompt(ModelCatalogUnavailable), Some(AUTO), false)
                        .await?
                }
            };
            (model, None)
        }
    };
    let provider = ProviderConfig {
        credential: Some(format!("openrouter:{id}")),
        context_window: window.map(|window| window.min(2_000_000)),
        ..ProviderConfig::new(ProviderKind::Openrouter, model)
    };
    let profile = format!("openrouter-{}", &id.simple().to_string()[..12]);
    let connected = save_provider(path, provider, &profile)?;
    Ok((connected, id))
}
