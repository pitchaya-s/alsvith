use std::path::Path;

use anyhow::{Context, Result, ensure};
use uuid::Uuid;

use super::{google, openai, openrouter};
use crate::config::{ProviderConfig, ProviderKind};

pub(crate) enum Connection {
    Openai(openai::Connection),
    Openrouter(openrouter::Connection),
    Google(google::Connection),
}

pub(crate) type ModelEntry = (String, String, Option<usize>);

impl Connection {
    pub(crate) fn open(
        config: &ProviderConfig,
        ephemeral: bool,
        data: &Path,
    ) -> Result<Option<Self>> {
        let reference = config.credential.as_deref().unwrap_or_default();
        let result = match config.kind {
            ProviderKind::ChatgptOauth => {
                ensure!(
                    !ephemeral,
                    "the OpenAI account profile uses its saved sign-in"
                );
                let id = reference
                    .strip_prefix("chatgpt:")
                    .context("missing OpenAI account registration")?
                    .parse()?;
                Self::Openai(openai::Accounts::open(data)?.connect(id)?)
            }
            ProviderKind::Openrouter if reference.starts_with("openrouter:") => {
                ensure!(
                    !ephemeral,
                    "the OpenRouter account profile uses its saved sign-in"
                );
                let id = reference
                    .strip_prefix("openrouter:")
                    .context("missing OpenRouter account ID")?
                    .parse()?;
                Self::Openrouter(openrouter::Accounts::open(data)?.connect(id)?)
            }
            ProviderKind::Gemini if reference.starts_with("google_adc:") => {
                ensure!(
                    !ephemeral,
                    "the Google account profile uses its saved sign-in"
                );
                let id = reference
                    .strip_prefix("google_adc:")
                    .context("missing Google account ID")?
                    .parse()?;
                Self::Google(google::Accounts::open(data)?.connect(id)?)
            }
            _ => return Ok(None),
        };
        Ok(Some(result))
    }

    pub(crate) fn id(&self) -> Uuid {
        match self {
            Self::Openai(account) => account.id(),
            Self::Openrouter(account) => account.id(),
            Self::Google(account) => account.id(),
        }
    }

    pub(crate) fn quota_project(&self) -> Option<&str> {
        match self {
            Self::Google(account) => Some(account.quota_project()),
            _ => None,
        }
    }

    pub(crate) async fn access_token(&self) -> Result<String> {
        match self {
            Self::Openai(account) => account.access_token().await,
            Self::Openrouter(account) => account.access_token(),
            Self::Google(account) => account.access_token().await,
        }
    }

    pub(crate) async fn models(&self) -> Result<Vec<ModelEntry>> {
        Ok(match self {
            Self::Openai(account) => account
                .models()
                .await?
                .into_iter()
                .map(|model| (model.slug, model.display_name, model.context_window))
                .collect(),
            Self::Openrouter(account) => account
                .models()
                .await?
                .into_iter()
                .map(|model| (model.id, model.name, model.context_window))
                .collect(),
            Self::Google(account) => account
                .models()
                .await?
                .into_iter()
                .map(|model| (model.id, model.name, model.context_window))
                .collect(),
        })
    }
}
