use anyhow::bail;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header, jwk::JwkSet};

use super::{super::local::valid_token, *};

impl Accounts {
    pub(super) async fn post(
        &self,
        endpoint: &str,
        fields: &[(&str, &str)],
    ) -> Result<reqwest::Response> {
        let body = {
            let mut serializer = url::form_urlencoded::Serializer::new(String::new());
            serializer.extend_pairs(fields.iter().copied());
            serializer.finish()
        };
        self.client
            .post(endpoint)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .body(body)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("could not reach ChatGPT authentication service"))
    }

    pub(super) async fn exchange(&self, fields: &[(&str, &str)]) -> Result<TokenResponse> {
        let response = self.post(TOKEN, fields).await?;
        if !response.status().is_success() {
            let status = response.status();
            let error = bounded_json::<serde_json::Value>(response).await.ok();
            if error.as_ref().and_then(|value| value["error"].as_str()) == Some("invalid_grant") {
                bail!(
                    "ChatGPT session or authorization code expired. Reconnect the account with alsvth auth login"
                );
            }
            bail!("ChatGPT authorization failed (HTTP {status})");
        }
        bounded_json(response)
            .await
            .context("read ChatGPT token response")
    }

    pub(super) async fn verify(&self, token: &str, client_id: &str, nonce: &str) -> Result<Claims> {
        let header =
            decode_header(token).map_err(|_| anyhow::anyhow!("invalid ChatGPT identity token"))?;
        ensure!(
            header.alg == Algorithm::RS256,
            "unsupported ChatGPT identity signature"
        );
        let kid = header
            .kid
            .context("ChatGPT identity token has no signing key ID")?;
        let response = self
            .client
            .get(JWKS)
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("could not get ChatGPT identity keys"))?;
        ensure!(
            response.status().is_success(),
            "ChatGPT identity keys are unavailable"
        );
        let keys: JwkSet = bounded_json(response).await?;
        let jwk = keys.find(&kid).context("ChatGPT signing key is missing")?;
        let key = DecodingKey::from_jwk(jwk).context("invalid ChatGPT signing key")?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[ISSUER]);
        validation.set_audience(&[client_id]);
        validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
        let claims = decode::<Claims>(token, &key, &validation)
            .map_err(|_| anyhow::anyhow!("could not verify ChatGPT identity"))?
            .claims;
        ensure!(
            claims.nonce == nonce && !claims.sub.is_empty(),
            "ChatGPT identity does not match this sign-in attempt"
        );
        Ok(claims)
    }
}

impl TokenResponse {
    pub(super) fn apply(self, old: Option<Credentials>) -> Result<Credentials> {
        ensure!(
            self.token_type.eq_ignore_ascii_case("bearer")
                && valid_token(&self.access_token)
                && self.expires_in > 0,
            "ChatGPT returned an invalid access token"
        );
        let refresh_token = self
            .refresh_token
            .or_else(|| old.as_ref().map(|entry| entry.refresh_token.clone()))
            .filter(|value| valid_token(value))
            .context("ChatGPT returned no renewable session")?;
        let id_token = old
            .as_ref()
            .map(|entry| entry.id_token.clone())
            .or(self.id_token)
            .filter(|value| valid_token(value))
            .context("ChatGPT returned no identity token")?;
        let scopes = self
            .scope
            .or_else(|| old.map(|entry| entry.scopes))
            .unwrap_or_default();
        ensure!(
            scopes.split_whitespace().any(|scope| scope == PLAN_SCOPE),
            "ChatGPT plan access was not authorized. Review access in ChatGPT or choose another provider"
        );
        Ok(Credentials {
            access_token: self.access_token,
            refresh_token,
            id_token,
            scopes,
            expires_at: now()?.saturating_add(self.expires_in),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_require_explicit_plan_scope_and_rotate_together() {
        let mut response = TokenResponse {
            access_token: "fixture-access".into(),
            refresh_token: Some("fixture-refresh".into()),
            id_token: Some("fixture-id".into()),
            expires_in: 600,
            scope: Some("openid email".into()),
            token_type: "Bearer".into(),
        };
        response.scope = Some(SCOPES.into());
        let old = response.apply(None).unwrap();
        let refresh = TokenResponse {
            access_token: "second-access".into(),
            refresh_token: Some("second-refresh".into()),
            id_token: None,
            expires_in: 600,
            scope: None,
            token_type: "Bearer".into(),
        }
        .apply(Some(old))
        .unwrap();
        assert_eq!(refresh.refresh_token, "second-refresh");
        assert_eq!(refresh.id_token, "fixture-id");
        let no_plan = TokenResponse {
            access_token: "fixture".into(),
            refresh_token: None,
            id_token: None,
            expires_in: 600,
            scope: Some("openid email".into()),
            token_type: "Bearer".into(),
        };
        assert!(no_plan.apply(Some(refresh)).is_err());
    }
}
