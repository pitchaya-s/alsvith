//! User OAuth for the Gemini Developer API using Cloud SDK Application Default Credentials.
//!
//! Install the Google Cloud CLI on Unix and make its `gcloud` launcher available on
//! `PATH`. Use an SDK installation with service account impersonation unset. Supply
//! a Google Auth Platform Desktop app client JSON and a Google Cloud project ID.
//! Configure the app's consent screen and authorize the signing-in user
//! (add them as a test user while the app is in external testing). The quota project
//! must have the Generative Language API enabled and the signing-in user must have
//! `serviceusage.services.use` on it (for example, via Service Usage Consumer).
//! `no_browser` uses gcloud's remote bootstrap flow, which also requires gcloud and
//! a browser on the trusted machine that completes the browser step.
//! Consent covers `cloud-platform` and `generative-language.retriever`.
//! [Google's ADC quickstart]
//!
//! Send the bearer token only to the official Gemini Developer API and include
//! `x-goog-user-project` with the registration's explicit project ID on every request.
//! That project supplies Gemini API quota and billing. Paid usage requires the
//! project's Gemini API billing setup. Available free-tier usage follows the
//! project's Gemini API tier. Google AI consumer subscriptions and Vertex AI are
//! separate products. Login obtains consent. Google checks project access and model
//! availability when an API request is made. [Gemini API billing]
//!
//! The adapter stores a private copy of the generated user ADC. `remove` deletes
//! local credentials. The Google Account consent grant is managed in Google Account.
//! Each gcloud invocation uses private `CLOUDSDK_CONFIG` storage and disables
//! HTTP trace and file logging. Cancelling the login future stops gcloud and
//! removes its temporary configuration.
//!
//! [Google's ADC quickstart]: https://aistudio.google.com/docs/oauth
//! [Gemini API billing]: https://aistudio.google.com/docs/billing

mod gcloud;
mod storage;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use reqwest::Client;
use serde::Deserialize;
use url::Url;
use uuid::Uuid;

use super::local::{bounded_json, https_client};
use storage::{Adc, DesktopClient, validate_project_id};

pub const INFERENCE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";

#[derive(Clone)]
pub struct Accounts {
    directory: PathBuf,
    client: Client,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Registration {
    pub id: Uuid,
    pub quota_project: String,
}

#[derive(Clone)]
pub struct Connection {
    accounts: Accounts,
    registration: Registration,
}

pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub context_window: Option<usize>,
}

impl Accounts {
    pub fn open(data: &Path) -> Result<Self> {
        let directory = data.join("google");
        crate::store::private_directory(data)?;
        crate::store::private_directory(&directory)?;
        Ok(Self {
            directory: directory.canonicalize()?,
            client: https_client()?,
        })
    }

    pub async fn login(
        &self,
        client_file: &Path,
        quota_project: &str,
        no_browser: bool,
    ) -> Result<Uuid> {
        self.authorize(client_file, quota_project, no_browser, true)
            .await
    }

    /// Opens the browser while the caller owns terminal input and drawing.
    pub async fn login_browser(&self, client_file: &Path, quota_project: &str) -> Result<Uuid> {
        self.authorize(client_file, quota_project, false, false)
            .await
    }

    async fn authorize(
        &self,
        client_file: &Path,
        quota_project: &str,
        no_browser: bool,
        terminal: bool,
    ) -> Result<Uuid> {
        validate_project_id(quota_project)?;
        let client = DesktopClient::read(client_file)?;
        let sdk = self.sdk_directory()?;
        let file = client.stage(sdk.path())?;
        gcloud::login(sdk.path(), file.path(), no_browser, terminal).await?;
        let adc = Adc::from_login(sdk.path(), &client)?;
        self.save(quota_project, adc)
    }

    pub fn connect(&self, id: Uuid) -> Result<Connection> {
        let record = self.read(id)?;
        Ok(Connection {
            accounts: self.clone(),
            registration: Registration {
                id,
                quota_project: record.quota_project,
            },
        })
    }
}

impl Connection {
    pub fn id(&self) -> Uuid {
        self.registration.id
    }

    pub fn quota_project(&self) -> &str {
        &self.registration.quota_project
    }

    pub async fn access_token(&self) -> Result<String> {
        let record = self.accounts.read(self.id())?;
        ensure!(
            record.quota_project == self.quota_project(),
            "Google connection's quota project changed. Reconnect before using it"
        );
        let sdk = self.accounts.sdk_directory()?;
        let file = record.adc.stage(sdk.path())?;
        gcloud::access_token(sdk.path(), &file).await
    }

    pub async fn models(&self) -> Result<Vec<CatalogModel>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(default)]
            models: Vec<Model>,
            next_page_token: Option<String>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Model {
            name: String,
            display_name: Option<String>,
            input_token_limit: Option<usize>,
            #[serde(default)]
            supported_generation_methods: Vec<String>,
        }

        let access_token = self.access_token().await?;
        let url = Url::parse(&format!("{INFERENCE_URL}/models"))?;
        let mut models = Vec::new();
        let mut page_token = String::new();
        for _ in 0..16 {
            let mut page_url = url.clone();
            page_url.query_pairs_mut().append_pair("pageSize", "100");
            if !page_token.is_empty() {
                page_url
                    .query_pairs_mut()
                    .append_pair("pageToken", &page_token);
            }
            let response = self
                .accounts
                .client
                .get(page_url)
                .bearer_auth(&access_token)
                .header("x-goog-user-project", self.quota_project())
                .send()
                .await
                .map_err(|_| anyhow::anyhow!("could not retrieve Gemini models"))?;
            ensure!(
                response.status().is_success(),
                "Gemini catalog returned HTTP {}. Check the API and permissions on the quota project",
                response.status()
            );
            let page: Page = bounded_json(response).await?;
            for model in page.models {
                if model
                    .supported_generation_methods
                    .iter()
                    .any(|method| method == "generateContent")
                {
                    let id = model
                        .name
                        .strip_prefix("models/")
                        .context("unexpected Gemini model name")?;
                    models.push(CatalogModel {
                        id: id.to_owned(),
                        name: model.display_name.unwrap_or_else(|| id.to_owned()),
                        context_window: model.input_token_limit,
                    });
                }
            }
            let Some(next) = page.next_page_token.filter(|token| !token.is_empty()) else {
                return Ok(models);
            };
            ensure!(next != page_token, "Gemini catalog repeated a page token");
            page_token = next;
        }
        anyhow::bail!("Gemini catalog exceeded the page limit")
    }
}
