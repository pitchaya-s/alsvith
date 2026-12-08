use std::{net::Ipv4Addr, time::Duration};

use anyhow::{Context, Result, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use url::Url;
use uuid::Uuid;

use super::{Accounts, INFERENCE_URL};
use crate::accounts::{
    local::{bounded_json, random_value, valid_token},
    loopback::{read_callback, send_callback},
};

pub struct SignIn {
    accounts: Accounts,
    url: Url,
    verifier: String,
    state: String,
}

impl SignIn {
    pub(super) fn new(accounts: Accounts) -> Result<Self> {
        let verifier = random_value();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse("https://openrouter.ai/auth")?;
        url.query_pairs_mut()
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge)
            .append_pair("key_label", "alsvith");
        Ok(Self {
            accounts,
            url,
            verifier,
            state: random_value(),
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub async fn listen(&mut self) -> Result<TcpListener> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let callback = format!(
            "http://localhost:{}/auth/callback",
            listener.local_addr()?.port()
        );
        self.url
            .query_pairs_mut()
            .append_pair("callback_url", &callback)
            .append_pair("state", &self.state);
        Ok(listener)
    }

    pub async fn wait(self, listener: TcpListener) -> Result<Uuid> {
        let code = tokio::time::timeout(Duration::from_secs(300), self.callback(listener))
            .await
            .context("OpenRouter sign-in timed out")??;
        self.exchange(&code).await
    }

    pub async fn exchange(self, code: &str) -> Result<Uuid> {
        #[derive(Deserialize)]
        struct Issued {
            key: String,
        }
        ensure!(
            valid_token(code) && code.len() <= 4096,
            "invalid OpenRouter authorization code"
        );
        let response = self.accounts.client.post(format!("{INFERENCE_URL}/auth/keys"))
            .json(&json!({"code":code, "code_verifier":self.verifier, "code_challenge_method":"S256"}))
            .send().await.map_err(|_| anyhow::anyhow!("could not reach OpenRouter authorization service"))?;
        ensure!(
            response.status().is_success(),
            "OpenRouter did not accept the authorization code (HTTP {})",
            response.status()
        );
        let issued: Issued = bounded_json(response).await?;
        self.accounts.save_key(&issued.key)
    }

    async fn callback(&self, listener: TcpListener) -> Result<String> {
        loop {
            let (mut socket, _) = listener.accept().await?;
            let request =
                tokio::time::timeout(Duration::from_secs(3), read_callback(&mut socket)).await;
            let Ok(Ok(target)) = request else { continue };
            if let Some(code) = redirect_code(&target, &self.state) {
                send_callback(
                    &mut socket,
                    200,
                    "Return to alsvth to finish connecting OpenRouter.",
                )
                .await;
                return Ok(code);
            }
            send_callback(
                &mut socket,
                400,
                "This callback does not match the pending sign-in.",
            )
            .await;
        }
    }
}

fn redirect_code(target: &str, state: &str) -> Option<String> {
    let query = target.strip_prefix("/auth/callback?")?;
    let mut fields = std::collections::HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if fields.insert(name, value).is_some() {
            return None;
        }
    }
    if fields.get("state")?.as_ref() != state || fields.contains_key("error") {
        return None;
    }
    fields
        .remove("code")
        .filter(|code| valid_token(code) && code.len() <= 4096)
        .map(|code| code.into_owned())
}

#[cfg(test)]
mod tests {
    use super::redirect_code;

    #[test]
    fn openrouter_callback_accepts_only_the_pending_attempt() {
        assert_eq!(
            redirect_code("/auth/callback?state=yes&code=abc", "yes").as_deref(),
            Some("abc")
        );
        for query in [
            "state=no&code=abc",
            "code=abc",
            "state=yes&code=abc&code=xyz",
            "state=yes&error=denied",
        ] {
            assert!(redirect_code(&format!("/auth/callback?{query}"), "yes").is_none());
        }
    }
}
