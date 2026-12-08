//! User-authorized API keys issued by OpenRouter's public PKCE service.

mod authorization;
mod storage;

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Result, ensure};
use reqwest::Client;
use serde::Deserialize;
use uuid::Uuid;

use super::local::{bounded_json, https_client};
pub use authorization::SignIn;

pub const INFERENCE_URL: &str = "https://openrouter.ai/api/v1";

#[derive(Clone)]
pub struct Accounts {
    directory: Arc<PathBuf>,
    client: Client,
}

pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub context_window: Option<usize>,
}

#[derive(Clone)]
pub struct Connection {
    accounts: Accounts,
    id: Uuid,
}

impl Accounts {
    pub fn open(data: &Path) -> Result<Self> {
        let directory = data.join("openrouter");
        crate::store::private_directory(data)?;
        crate::store::private_directory(&directory)?;
        Ok(Self {
            directory: Arc::new(directory),
            client: https_client()?,
        })
    }

    pub fn connect(&self, id: Uuid) -> Result<Connection> {
        self.read_key(id)?;
        Ok(Connection {
            accounts: self.clone(),
            id,
        })
    }

    pub fn start(&self) -> Result<SignIn> {
        SignIn::new(self.clone())
    }
}

impl Connection {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn access_token(&self) -> Result<String> {
        self.accounts.read_key(self.id)
    }

    pub async fn models(&self) -> Result<Vec<CatalogModel>> {
        #[derive(Deserialize)]
        struct Catalog {
            data: Vec<Model>,
        }
        #[derive(Deserialize)]
        struct Model {
            id: String,
            name: String,
            context_length: Option<usize>,
            #[serde(default)]
            supported_parameters: Vec<String>,
        }
        let url = format!("{INFERENCE_URL}/models?supported_parameters=tools");
        // The catalog is public. The issued inference credential stays out of this request.
        let response = self
            .accounts
            .client
            .get(url)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("could not retrieve OpenRouter models"))?;
        ensure!(
            response.status().is_success(),
            "OpenRouter catalog returned HTTP {}",
            response.status()
        );
        let catalog: Catalog = bounded_json(response).await?;
        Ok(catalog
            .data
            .into_iter()
            .filter(|model| {
                model
                    .supported_parameters
                    .iter()
                    .any(|name| name == "tools")
            })
            .map(|model| CatalogModel {
                id: model.id,
                name: model.name,
                context_window: model.context_length,
            })
            .collect())
    }
}
