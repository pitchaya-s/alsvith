use std::path::Path;

use alsvith_local::config::{LoadedConfig, OnboardingPrompt::*};
use anyhow::{Context, Result};
use crossterm::event::EventStream;
use ratatui::DefaultTerminal;

use crate::{
    auth,
    setup::{
        Connected,
        dialog::{Cancelled, Choice, Dialog},
    },
};

use super::{onboarding::Onboarding, open_terminal, restore_terminal};

pub(crate) async fn configure(config: &LoadedConfig, data: &Path) -> Result<bool> {
    let mut terminal = open_terminal(config.settings.ui.enhanced_keys)?;
    let result = connect(config, data, &mut terminal, &mut EventStream::new()).await;
    restore_terminal(result).map(|result| result.is_some())
}

pub(super) async fn connect(
    config: &LoadedConfig,
    data: &Path,
    terminal: &mut DefaultTerminal,
    events: &mut EventStream,
) -> Result<Option<Connected>> {
    let settings = &config.settings;
    let mut ui = Onboarding::new(
        terminal,
        events,
        &settings.ui,
        settings.themes.get(&settings.ui.theme),
    );
    let copy = &settings.ui.onboarding;
    let methods = copy
        .provider_order
        .iter()
        .map(|id| {
            auth::methods()
                .iter()
                .copied()
                .find(|method| method.id() == id)
                .with_context(|| format!("unknown onboarding provider {id:?}"))
        })
        .collect::<Result<Vec<_>>>()?;
    let providers = methods
        .iter()
        .map(|method| {
            let item = &copy.providers[method.id()];
            Choice::new(item.label.clone(), item.detail.clone())
        })
        .collect::<Vec<_>>();
    let mut selected = copy
        .provider_order
        .iter()
        .position(|id| id == &copy.default_provider)
        .unwrap_or_default();
    loop {
        selected = match ui
            .choose(copy.prompt(ChooseProvider), &providers, selected)
            .await
        {
            Ok(chosen) => chosen,
            Err(error) if error.is::<Cancelled>() => return Ok(None),
            Err(error) => return Err(error),
        };
        let result = auth::connect(&config.path, data, methods[selected], &mut ui).await;
        match result {
            Ok(connected) => return Ok(Some(connected)),
            Err(error) if error.is::<Cancelled>() => {}
            Err(error) => {
                let choices = [
                    Choice::new(
                        copy.prompt(TryAnother),
                        crate::safe_text(&format!("{error:#}")),
                    ),
                    Choice::new(copy.prompt(ExitSetup), ""),
                ];
                match ui.choose(copy.prompt(SetupStopped), &choices, 0).await {
                    Ok(0) => {}
                    Ok(_) => return Ok(None),
                    Err(error) if error.is::<Cancelled>() => return Ok(None),
                    Err(error) => return Err(error),
                }
            }
        }
    }
}
