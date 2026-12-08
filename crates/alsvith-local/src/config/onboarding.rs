use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

pub(super) const DEFAULT_ONBOARDING: &str = include_str!("../../defaults/onboarding.lua");

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingPrompt {
    ChooseProvider,
    ConnectProvider,
    ConnectProviderDetail,
    SetupStopped,
    TryAnother,
    ExitSetup,
    SetupBrand,
    SetupSearch,
    SetupEmpty,
    SetupChooseHint,
    SetupTextHint,
    SetupWaitingHint,
    SetupMaskedHelp,
    SetupCopyHint,
    SetupLinkCopied,
    SetupClipboardUnavailable,
    ModelIdentifier,
    BaseUrl,
    ContextWindow,
    EnableTools,
    EnableFunctionCalling,
    CredentialSource,
    CredentialEnvName,
    CredentialKeyringName,
    CredentialNoneName,
    EnvironmentName,
    ApiKey,
    CredentialEnvironment,
    CredentialKeyring,
    CredentialNone,
    ConfirmNo,
    ConfirmYes,
    ConfirmSkip,
    SendTest,
    TestDetail,
    Testing,
    SaveKeyFailed,
    StoreUnavailable,
    UseEnvFallback,
    ChatgptAccounts,
    UseAccount,
    ReconnectAccount,
    ConnectAnother,
    ConnectAnotherDetail,
    AuthorizeChatgpt,
    LoadChatgptModels,
    ChooseChatgptModel,
    AuthorizeOpenrouter,
    LoadOpenrouterModels,
    ChooseOpenrouterModel,
    OpenrouterAuto,
    OpenrouterCode,
    OpenrouterConnecting,
    AuthorizeGoogle,
    GoogleProject,
    GoogleClient,
    LoadGoogleModels,
    ChooseGoogleModel,
    GoogleQuotaHelp,
    BrowserManual,
    BrowserWait,
    ModelCatalogLoading,
    ModelCatalog,
    ModelManual,
    ModelManualDetail,
    ModelCatalogUnavailable,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardingProvider {
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OnboardingSettings {
    pub default_provider: String,
    pub provider_order: Vec<String>,
    pub local_endpoint: String,
    pub context_window: usize,
    pub providers: BTreeMap<String, OnboardingProvider>,
    pub prompts: BTreeMap<OnboardingPrompt, String>,
}

impl Default for OnboardingSettings {
    fn default() -> Self {
        Self::bundled().clone()
    }
}

impl OnboardingSettings {
    pub fn bundled() -> &'static Self {
        #[derive(Deserialize)]
        struct Defaults {
            ui: Setup,
        }
        #[derive(Deserialize)]
        struct Setup {
            onboarding: OnboardingSettings,
        }
        static SETTINGS: OnceLock<OnboardingSettings> = OnceLock::new();
        SETTINGS.get_or_init(|| {
            let defaults: Defaults = super::lua::read(DEFAULT_ONBOARDING, "bundled onboarding")
                .expect("embedded onboarding defaults parse");
            defaults.ui.onboarding
        })
    }

    pub fn prompt(&self, prompt: OnboardingPrompt) -> &str {
        self.prompts
            .get(&prompt)
            .map_or_else(|| Self::bundled().prompts[&prompt].as_str(), String::as_str)
    }

    pub(super) fn validate(&self) -> Result<()> {
        let defaults = Self::bundled();
        ensure!(
            self.provider_order.contains(&self.default_provider),
            "onboarding default_provider must be listed in provider_order"
        );
        let mut seen = BTreeSet::new();
        for id in &self.provider_order {
            ensure!(
                seen.insert(id)
                    && defaults.providers.contains_key(id)
                    && self.providers.contains_key(id),
                "unknown or duplicate onboarding provider {id:?}"
            );
        }
        for (id, provider) in &self.providers {
            ensure!(
                defaults.providers.contains_key(id)
                    && valid_line(&provider.label)
                    && valid_line(&provider.detail),
                "invalid onboarding copy for provider {id:?}"
            );
        }
        for (prompt, text) in &self.prompts {
            ensure!(valid_line(text), "invalid onboarding prompt {prompt:?}");
        }
        let endpoint = url::Url::parse(&self.local_endpoint);
        ensure!(
            endpoint.is_ok_and(|url| matches!(url.scheme(), "https" | "http")
                && url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none()),
            "invalid onboarding local_endpoint"
        );
        ensure!(
            (1024..=2_000_000).contains(&self.context_window),
            "invalid onboarding context_window"
        );
        Ok(())
    }
}

fn valid_line(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 300 && !text.chars().any(char::is_control)
}
