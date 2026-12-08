use std::{
    io::{self, IsTerminal},
    path::Path,
    time::Duration,
};

use alsvith_core::{Inference, Message, Model};
use alsvith_local::{
    config::{OnboardingPrompt::*, ProviderConfig, ProviderKind, validate_provider},
    credentials,
    provider::{HttpModel, endpoint},
};
use anyhow::{Context, Result, ensure};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::auth::Method;

use super::{
    Connected,
    dialog::{Choice, Console, Dialog},
    save_provider,
};

pub(crate) async fn api_provider(
    path: &Path,
    data: &Path,
    method: Method,
    selected_model: Option<&str>,
) -> Result<()> {
    ensure!(
        io::stdin().is_terminal() && io::stderr().is_terminal(),
        "interactive provider setup needs a terminal"
    );
    api_provider_with(path, data, method, selected_model, &mut Console).await?;
    eprintln!("Saved provider settings to {}", path.display());
    Ok(())
}

pub(crate) async fn api_provider_with(
    path: &Path,
    data: &Path,
    method: Method,
    selected_model: Option<&str>,
    ui: &mut impl Dialog,
) -> Result<Connected> {
    let local = method == Method::Local;
    let api = method
        .api()
        .context("missing API configuration for provider")?;
    let model = match selected_model {
        Some(model) => Some(model.to_owned()),
        None if !ui.browse_models() => {
            Some(ui.text(&ui.prompt(ModelIdentifier), None, false).await?)
        }
        None => None,
    };
    let base_url = if local {
        let suggested = ui.presentation().local_endpoint.clone();
        Some(
            ui.text(&ui.prompt(BaseUrl), Some(&suggested), false)
                .await?,
        )
    } else {
        api.base.map(str::to_owned)
    };
    let context_window = if api.kind == ProviderKind::OpenaiCompatible {
        let suggested = ui.presentation().context_window.to_string();
        Some(
            ui.text(&ui.prompt(ContextWindow), Some(&suggested), false)
                .await?
                .parse()
                .context("invalid context window")?,
        )
    } else {
        None
    };
    let title = ui.prompt(EnableTools);
    let detail = ui.prompt(EnableFunctionCalling);
    let tool_mode = if api.hosted_tools || (local && confirm(ui, &title, &detail).await?) {
        Some("compatible".into())
    } else {
        None
    };
    let mut choices = vec![
        Choice::new(
            ui.prompt(CredentialEnvName),
            format!("{} · {}", ui.prompt(CredentialEnvironment), api.variable),
        ),
        Choice::new(
            ui.prompt(CredentialKeyringName),
            ui.prompt(CredentialKeyring),
        ),
    ];
    if local {
        choices.push(Choice::new(
            ui.prompt(CredentialNoneName),
            ui.prompt(CredentialNone),
        ));
    }
    let source = ui
        .choose(
            &ui.prompt(CredentialSource),
            &choices,
            if local { 2 } else { 0 },
        )
        .await?;
    let mut secret = None;
    let credential = match source {
        0 => Some(environment_reference(ui, api.variable).await?),
        1 => {
            let value = ui.text(&ui.prompt(ApiKey), None, true).await?;
            ensure!(!value.is_empty(), "credential is empty");
            let id = format!("provider-{}", Uuid::new_v4());
            secret = Some((id.clone(), value));
            Some(format!("keyring:{id}"))
        }
        _ => None,
    };
    let choose_model = model.is_none();
    let mut provider = ProviderConfig {
        base_url,
        credential,
        context_window,
        tool_mode,
        // The catalog request does not use the model. Setup replaces it before saving.
        ..ProviderConfig::new(api.kind, model.unwrap_or_else(|| "catalog-probe".into()))
    };
    if choose_model {
        let secret = secret.as_ref().map(|(_, value)| value.clone());
        let adapter = HttpModel::new("primary", provider.clone(), secret, data)?;
        let (model, window) = pick_model(ui, &adapter).await?;
        provider.model = model;
        provider.context_window = provider.context_window.or(window);
    }
    validate_provider(&provider)?;
    let destination = endpoint(&provider)?.origin().ascii_serialization();
    let title = format!("{} · {destination}", ui.prompt(SendTest));
    let detail = ui.prompt(TestDetail);
    if confirm(ui, &title, &detail).await? {
        let adapter = HttpModel::new(
            "primary",
            provider.clone(),
            secret.as_ref().map(|(_, value)| value.clone()),
            data,
        )?;
        let history = [Message::User {
            text: "Reply with OK.".into(),
        }];
        let cancel = CancellationToken::new();
        ui.wait(&ui.prompt(Testing), &destination, async {
            tokio::time::timeout(
                Duration::from_secs(25),
                adapter.generate(
                    Inference {
                        instructions: "This is a connectivity test.",
                        history: &history,
                        tools: &[],
                        max_output_tokens: 512,
                        effort: Default::default(),
                        output_schema: None,
                    },
                    Box::new(|_| {}),
                    cancel,
                ),
            )
            .await
            .context("provider test timed out")??;
            Ok(())
        })
        .await?;
    }
    if let Some((id, value)) = secret.as_ref()
        && credentials::save(id, value).is_err()
    {
        let choices = [
            Choice::new(ui.prompt(UseEnvFallback), ui.prompt(StoreUnavailable)),
            Choice::new(ui.prompt(ExitSetup), ""),
        ];
        if ui.choose(&ui.prompt(SaveKeyFailed), &choices, 0).await? != 0 {
            return Err(super::dialog::Cancelled.into());
        }
        provider.credential = Some(environment_reference(ui, api.variable).await?);
    }
    save_provider(path, provider, method.id())
}

async fn environment_reference(ui: &mut impl Dialog, variable: &str) -> Result<String> {
    let value = ui
        .text(&ui.prompt(EnvironmentName), Some(variable), false)
        .await?;
    Ok(format!("env:{value}"))
}

async fn confirm(ui: &mut impl Dialog, title: &str, detail: &str) -> Result<bool> {
    let choices = [
        Choice::new(ui.prompt(ConfirmNo), ui.prompt(ConfirmSkip)),
        Choice::new(ui.prompt(ConfirmYes), detail),
    ];
    Ok(ui.choose(title, &choices, 0).await? == 1)
}

async fn pick_model(ui: &mut impl Dialog, adapter: &HttpModel) -> Result<(String, Option<usize>)> {
    let catalog = ui
        .wait(
            &ui.prompt(ModelCatalogLoading),
            "",
            adapter.discover_models(),
        )
        .await;
    if let Err(error) = &catalog
        && error.is::<super::dialog::Cancelled>()
    {
        return Err(super::dialog::Cancelled.into());
    }
    let manual_title = if let Ok(entries) = &catalog
        && !entries.is_empty()
    {
        let mut choices = entries
            .iter()
            .map(|(id, label, _)| {
                Choice::new(
                    crate::safe_text(label),
                    if id != label { id.as_str() } else { "" },
                )
            })
            .collect::<Vec<_>>();
        choices.push(Choice::new(
            ui.prompt(ModelManual),
            ui.prompt(ModelManualDetail),
        ));
        let selected = ui.choose(&ui.prompt(ModelCatalog), &choices, 0).await?;
        if let Some((id, _, window)) = entries.get(selected) {
            return Ok((id.clone(), *window));
        }
        ModelIdentifier
    } else {
        ModelCatalogUnavailable
    };
    Ok((ui.text(&ui.prompt(manual_title), None, false).await?, None))
}
