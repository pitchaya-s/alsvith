//! Sign in with ChatGPT and issue credentials for the official OpenAI API.

mod callback;
mod protocol;
mod storage;

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

use super::local::{bounded_json, now, random_value};

const ISSUER: &str = "https://auth.openai.com";
const RESOURCE: &str = "https://api.openai.com/v1";
const AUTHORIZE: &str = "https://auth.openai.com/api/accounts/authorize";
const TOKEN: &str = "https://auth.openai.com/api/accounts/oauth/token";
const REVOKE: &str = "https://auth.openai.com/api/accounts/oauth/revoke";
const JWKS: &str = "https://auth.openai.com/.well-known/jwks.json";
const PLAN_SCOPE: &str = "chatgpt.tokens.use.direct";
const SCOPES: &str =
    "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct";
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Clone)]
pub struct Accounts {
    directory: PathBuf,
    client: Client,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Identity {
    pub id: Uuid,
    pub email: Option<String>,
    client_id: String,
    subject: String,
}

#[derive(Deserialize, Serialize)]
struct Record {
    identity: Identity,
    credentials: Option<Credentials>,
}

#[derive(Deserialize, Serialize)]
struct Credentials {
    access_token: String,
    refresh_token: String,
    id_token: String,
    expires_at: u64,
    scopes: String,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
    expires_in: u64,
    scope: Option<String>,
    token_type: String,
}

#[derive(Deserialize, Serialize)]
struct Claims {
    sub: String,
    nonce: String,
    email: Option<String>,
}

#[derive(Deserialize)]
pub struct CatalogModel {
    pub slug: String,
    pub display_name: String,
    pub context_window: Option<usize>,
    visibility: String,
}

pub struct SignIn {
    accounts: Accounts,
    previous: Option<Identity>,
    listener: TcpListener,
    redirect: String,
    url: Url,
    state: String,
    nonce: String,
    verifier: String,
}

#[derive(Clone)]
pub struct Connection {
    accounts: Accounts,
    identity: Identity,
}

impl Accounts {
    pub fn open(data_dir: &Path) -> Result<Self> {
        let directory = data_dir.join("chatgpt");
        crate::store::private_directory(data_dir)?;
        crate::store::private_directory(&directory)?;
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(25))
            .build()?;
        Ok(Self { directory, client })
    }

    pub fn list(&self) -> Result<Vec<(Identity, bool)>> {
        let mut entries = Vec::new();
        for file in fs::read_dir(&self.directory)? {
            let file = file?;
            let name = file.file_name();
            let Some(id) = name
                .to_str()
                .and_then(|s| s.strip_suffix(".json"))
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                continue;
            };
            let record = self.read(id)?;
            entries.push((record.identity, record.credentials.is_some()));
        }
        entries.sort_by_key(|(identity, _)| identity.id);
        Ok(entries)
    }

    pub fn connect(&self, id: Uuid) -> Result<Connection> {
        let record = self
            .read(id)
            .context("ChatGPT account is unavailable. Run alsvth auth login")?;
        ensure!(
            record.credentials.is_some(),
            "ChatGPT account is signed out. Run alsvth auth login --account {id}"
        );
        Ok(Connection {
            accounts: self.clone(),
            identity: record.identity,
        })
    }

    pub async fn start(&self, account: Option<Uuid>) -> Result<SignIn> {
        let previous = account
            .map(|id| self.read(id).map(|record| record.identity))
            .transpose()?;
        let host_id = self.host_id()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .context("start ChatGPT sign-in listener")?;
        let redirect = format!(
            "http://127.0.0.1:{}/auth/callback",
            listener.local_addr()?.port()
        );
        let state = random_value();
        let nonce = random_value();
        let verifier = random_value();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse(AUTHORIZE)?;
        let mut params = url.query_pairs_mut();
        let client = previous
            .as_ref()
            .map_or("dynamic_agent_client", |identity| {
                identity.client_id.as_str()
            });
        params
            .append_pair("client_id", client)
            .append_pair("ext_agent_host_id", &host_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", SCOPES)
            .append_pair("resource", RESOURCE)
            .append_pair("state", &state)
            .append_pair("nonce", &nonce)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge);
        if previous.is_none() {
            params.append_pair("agent_name_hint", "alsvith");
        }
        drop(params);
        Ok(SignIn {
            accounts: self.clone(),
            previous,
            listener,
            redirect,
            url,
            state,
            nonce,
            verifier,
        })
    }

    pub async fn sign_out(&self, id: Uuid) -> Result<bool> {
        let _lock = self.lock(id).await?;
        let mut record = self.read(id)?;
        let Some(credentials) = record.credentials.take() else {
            return Ok(true);
        };
        let confirmed = self
            .post(
                REVOKE,
                &[
                    ("token", &credentials.refresh_token),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &record.identity.client_id),
                ],
            )
            .await
            .is_ok_and(|response| response.status() == StatusCode::OK);
        self.save(&record)?;
        Ok(confirmed)
    }
}

impl Connection {
    pub fn id(&self) -> Uuid {
        self.identity.id
    }

    pub async fn access_token(&self) -> Result<String> {
        let record = self.accounts.read(self.identity.id)?;
        self.ensure_identity(&record.identity)?;
        let credentials = record
            .credentials
            .context("ChatGPT account is signed out")?;
        if credentials.expires_at > now()?.saturating_add(60) {
            return Ok(credentials.access_token);
        }
        let lock = self.accounts.lock(self.identity.id).await?;
        let mut record = self.accounts.read(self.identity.id)?;
        self.ensure_identity(&record.identity)?;
        let old = record
            .credentials
            .take()
            .context("ChatGPT account is signed out")?;
        if old.expires_at > now()?.saturating_add(60) {
            return Ok(old.access_token);
        }
        let accounts = self.accounts.clone();
        let refreshed = tokio::spawn(async move {
            let _lock = lock;
            let response = accounts
                .exchange(&[
                    ("grant_type", "refresh_token"),
                    ("client_id", &record.identity.client_id),
                    ("refresh_token", &old.refresh_token),
                    ("resource", RESOURCE),
                ])
                .await?;
            let mut credentials = response.apply(Some(old))?;
            let token = std::mem::take(&mut credentials.access_token);
            credentials.access_token = token.clone();
            record.credentials = Some(credentials);
            accounts.save(&record)?;
            Ok::<_, anyhow::Error>(token)
        });
        refreshed.await.context("ChatGPT refresh task stopped")?
    }

    pub async fn models(&self) -> Result<Vec<CatalogModel>> {
        #[derive(Deserialize)]
        struct Catalog {
            models: Vec<CatalogModel>,
        }
        let token = self.access_token().await?;
        let response = self
            .accounts
            .client
            .get(format!("{RESOURCE}/models"))
            .bearer_auth(token)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("could not retrieve ChatGPT models"))?;
        ensure!(
            response.status().is_success(),
            "ChatGPT model catalog unavailable (HTTP {})",
            response.status()
        );
        let catalog: Catalog = bounded_json(response).await?;
        Ok(catalog
            .models
            .into_iter()
            .filter(|model| model.visibility == "list" && !model.slug.is_empty())
            .collect())
    }

    fn ensure_identity(&self, other: &Identity) -> Result<()> {
        ensure!(
            self.identity.client_id == other.client_id && self.identity.subject == other.subject,
            "ChatGPT account registration changed. Reconnect before sending this session"
        );
        Ok(())
    }
}
