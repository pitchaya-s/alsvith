use std::{io::IsTerminal, path::Path};

use alsvith_local::{
    accounts::openai::{Accounts, Identity},
    config::{OnboardingPrompt::*, ProviderConfig, ProviderKind},
};
use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use crate::setup::{
    Connected,
    dialog::{Choice, Console, Dialog},
    save_provider,
};

pub(super) async fn sign_in(
    accounts: &Accounts,
    account: Option<Uuid>,
    no_browser: bool,
) -> Result<Identity> {
    sign_in_with(accounts, account, no_browser, &mut Console).await
}

async fn sign_in_with(
    accounts: &Accounts,
    account: Option<Uuid>,
    no_browser: bool,
    ui: &mut impl Dialog,
) -> Result<Identity> {
    let pending = accounts.start(account).await?;
    let detail = super::browser_instructions(pending.url().as_str(), no_browser, ui);
    ui.wait(&ui.prompt(AuthorizeChatgpt), &detail, pending.finish())
        .await
}

pub(super) async fn connect(path: &Path, data: &Path, ui: &mut impl Dialog) -> Result<Connected> {
    let accounts = Accounts::open(data)?;
    let saved = accounts.list()?;
    let account = if saved.is_empty() {
        None
    } else {
        let mut choices = saved
            .iter()
            .map(|(identity, active)| {
                Choice::new(
                    label(identity),
                    ui.prompt(if *active {
                        UseAccount
                    } else {
                        ReconnectAccount
                    }),
                )
            })
            .collect::<Vec<_>>();
        choices.push(Choice::new(
            ui.prompt(ConnectAnother),
            ui.prompt(ConnectAnotherDetail),
        ));
        saved.get(ui.choose(&ui.prompt(ChatgptAccounts), &choices, 0).await?)
    };
    let identity = match account {
        Some((identity, true)) => identity.clone(),
        Some((identity, false)) => sign_in_with(&accounts, Some(identity.id), false, ui).await?,
        None => sign_in_with(&accounts, None, false, ui).await?,
    };
    let provider = select_provider_with(&accounts, &identity, None, true, ui).await?;
    let id = provider_id(&identity);
    save_provider(path, provider, &id)
}

pub(super) async fn select_provider(
    accounts: &Accounts,
    identity: &Identity,
    selected: Option<&str>,
) -> Result<ProviderConfig> {
    select_provider_with(
        accounts,
        identity,
        selected,
        std::io::stdin().is_terminal(),
        &mut Console,
    )
    .await
}

async fn select_provider_with(
    accounts: &Accounts,
    identity: &Identity,
    selected: Option<&str>,
    interactive: bool,
    ui: &mut impl Dialog,
) -> Result<ProviderConfig> {
    let connection = accounts.connect(identity.id)?;
    let models = ui
        .wait(
            &ui.prompt(LoadChatgptModels),
            &label(identity),
            connection.models(),
        )
        .await?;
    ensure!(
        !models.is_empty(),
        "The connected ChatGPT account has no available models"
    );
    let model = if let Some(id) = selected {
        models
            .iter()
            .find(|model| model.slug == id)
            .context("model is unavailable for this ChatGPT account")?
    } else if interactive {
        let choices = models
            .iter()
            .map(|model| {
                let detail = model.context_window.map_or_else(
                    || model.slug.clone(),
                    |window| format!("{} · {window} context", model.slug),
                );
                Choice::new(model.display_name.clone(), detail)
            })
            .collect::<Vec<_>>();
        &models[ui
            .choose(&ui.prompt(ChooseChatgptModel), &choices, 0)
            .await?]
    } else {
        &models[0]
    };
    Ok(ProviderConfig {
        credential: Some(format!("chatgpt:{}", identity.id)),
        context_window: model
            .context_window
            .map(|window| window.clamp(8192, 2_000_000)),
        ..ProviderConfig::new(ProviderKind::ChatgptOauth, model.slug.clone())
    })
}

pub(super) fn label(identity: &Identity) -> String {
    crate::safe_text(identity.email.as_deref().unwrap_or("ChatGPT account"))
}

pub(super) fn provider_id(identity: &Identity) -> String {
    format!("chatgpt-{}", &identity.id.simple().to_string()[..12])
}
