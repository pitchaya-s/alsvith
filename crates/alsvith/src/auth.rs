mod google;
mod methods;
mod openai;
mod openrouter;

use std::path::{Path, PathBuf};

use alsvith_local::accounts;
use anyhow::{Result, ensure};
use clap::Subcommand;
use uuid::Uuid;

use crate::setup::{Connected, dialog::Dialog, save_provider};

pub(crate) use methods::Method;

pub(crate) fn methods() -> &'static [Method] {
    methods::METHODS
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Show the supported providers and sign-in methods.
    Providers,
    /// Connect a provider, discover its models, and save a profile.
    Login {
        /// The account, API key, or local endpoint route to connect.
        #[arg(value_enum, default_value = "openai")]
        provider: Method,
        /// Reconnect this registration where the provider supports reconnect.
        #[arg(long)]
        account: Option<Uuid>,
        /// Display sign-in instructions without opening a browser.
        #[arg(long)]
        no_browser: bool,
        /// Paste an authorization code instead of using a local callback.
        #[arg(long)]
        device: bool,
        /// Select the model to save with the new connection.
        #[arg(long)]
        model: Option<String>,
        /// Google Cloud Desktop OAuth client JSON (gemini-oauth).
        #[arg(long)]
        client_json: Option<PathBuf>,
        /// Google Cloud project for Gemini quota and billing (gemini-oauth).
        #[arg(long)]
        quota_project: Option<String>,
    },
    /// Inspect saved managed connections.
    List,
    /// Disconnect a saved managed connection.
    Logout {
        /// The registration ID from auth list.
        account: Uuid,
        /// Choose the sign-in route for the registration.
        #[arg(long, value_enum, default_value = "openai")]
        provider: Method,
    },
}

pub(crate) async fn run(config: &Path, data: &Path, command: Command) -> Result<()> {
    match command {
        Command::Providers => {
            for provider in methods() {
                println!("{:<14} {}", provider.id(), provider.label());
            }
        }
        Command::Login {
            provider,
            account,
            no_browser,
            model,
            device,
            client_json,
            quota_project,
        } => {
            ensure!(
                provider == Method::GeminiOauth
                    || (client_json.is_none() && quota_project.is_none()),
                "--client-json and --quota-project are for Gemini OAuth"
            );
            match provider {
                Method::Openai => {
                    ensure!(
                        !device,
                        "OpenAI account authorization uses a local browser callback"
                    );
                    let accounts = accounts::openai::Accounts::open(data)?;
                    let identity = openai::sign_in(&accounts, account, no_browser).await?;
                    let settings =
                        openai::select_provider(&accounts, &identity, model.as_deref()).await?;
                    let id = openai::provider_id(&identity);
                    let connected = save_provider(config, settings, &id)?;
                    println!("Connected ChatGPT · profile {}", connected.profile);
                }
                Method::Openrouter => {
                    ensure!(
                        account.is_none(),
                        "OpenRouter issues a new key on each connection"
                    );
                    openrouter::login(config, data, no_browser, device, model.as_deref()).await?;
                }
                Method::GeminiOauth => {
                    ensure!(
                        account.is_none() && !device,
                        "Google OAuth creates a new local registration"
                    );
                    google::login(
                        config,
                        data,
                        no_browser,
                        model.as_deref(),
                        client_json.as_deref(),
                        quota_project.as_deref(),
                    )
                    .await?;
                }
                _ => {
                    ensure!(
                        account.is_none() && !device && !no_browser,
                        "this provider uses an API credential or a local endpoint"
                    );
                    crate::setup::api_provider(config, data, provider, model.as_deref()).await?;
                }
            }
        }
        Command::List => {
            let mut count = 0;
            for (identity, signed_in) in accounts::openai::Accounts::open(data)?.list()? {
                count += 1;
                println!(
                    "openai     {}  {}  {}",
                    identity.id,
                    openai::label(&identity),
                    if signed_in { "connected" } else { "signed out" }
                );
            }
            for id in accounts::openrouter::Accounts::open(data)?.list()? {
                count += 1;
                println!("openrouter {id}  connected");
            }
            for entry in accounts::google::Accounts::open(data)?.list()? {
                count += 1;
                println!("gemini-oauth {}  {}", entry.id, entry.quota_project);
            }
            if count == 0 {
                println!("No managed connections. Run alsvth auth providers to see login methods.");
            }
        }
        Command::Logout { account, provider } => match provider {
            Method::Openai => {
                if accounts::openai::Accounts::open(data)?
                    .sign_out(account)
                    .await?
                {
                    println!("Disconnected {account}.");
                } else {
                    println!(
                        "Disconnected locally. To revoke the connection, open ChatGPT settings."
                    );
                }
            }
            Method::Openrouter => {
                accounts::openrouter::Accounts::open(data)?.remove(account)?;
                println!(
                    "Disconnected locally. Revoke the issued key at https://openrouter.ai/settings/keys."
                );
            }
            Method::GeminiOauth => {
                accounts::google::Accounts::open(data)?.remove(account)?;
                println!("Disconnected locally. Review the consent grant in your Google Account.");
            }
            _ => anyhow::bail!(
                "this method uses a user-managed credential. Remove the profile or revoke the key at the provider"
            ),
        },
    }
    Ok(())
}

pub(crate) async fn connect(
    path: &Path,
    data: &Path,
    method: Method,
    ui: &mut impl Dialog,
) -> Result<Connected> {
    match method {
        Method::Openai => openai::connect(path, data, ui).await,
        Method::Openrouter => openrouter::configure(path, data, false, false, None, ui)
            .await
            .map(|(connected, _)| connected),
        Method::GeminiOauth => google::connect(path, data, ui).await,
        method => crate::setup::api_provider_with(path, data, method, None, ui).await,
    }
}

fn browser_instructions(url: &str, no_browser: bool, ui: &impl Dialog) -> String {
    use alsvith_local::config::OnboardingPrompt::{BrowserManual, BrowserWait};
    if no_browser || webbrowser::open(url).is_err() {
        format!("{}\n{url}", ui.prompt(BrowserManual))
    } else {
        ui.prompt(BrowserWait)
    }
}
fn checked_model_id(id: &str) -> Result<&str> {
    anyhow::ensure!(!id.trim().is_empty(), "enter a model identifier");
    Ok(id.trim())
}
