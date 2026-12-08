use super::{
    super::{
        local::valid_token,
        loopback::{read_callback, send_callback},
    },
    *,
};
use anyhow::bail;

impl SignIn {
    pub fn url(&self) -> &Url {
        &self.url
    }

    pub async fn finish(self) -> Result<Identity> {
        let redirect = tokio::time::timeout(CALLBACK_TIMEOUT, self.callback())
            .await
            .context("ChatGPT sign-in timed out")??;
        let id = self
            .previous
            .as_ref()
            .map_or_else(Uuid::new_v4, |identity| identity.id);
        let _lock = self.accounts.lock(id).await?;
        let payload = self
            .accounts
            .exchange(&[
                ("grant_type", "authorization_code"),
                ("client_id", &redirect.client_id),
                ("code", &redirect.code),
                ("code_verifier", &self.verifier),
                ("redirect_uri", &self.redirect),
                ("resource", RESOURCE),
            ])
            .await?;
        let id_token = payload
            .id_token
            .as_deref()
            .context("ChatGPT returned no identity token")?;
        let validated = self
            .accounts
            .verify(id_token, &redirect.client_id, &self.nonce)
            .await?;
        if let Some(previous) = self.previous.as_ref() {
            ensure!(
                previous.subject == validated.sub,
                "ChatGPT sign-in returned a different account"
            );
        }
        let identity = Identity {
            id,
            email: validated.email,
            client_id: redirect.client_id,
            subject: validated.sub,
        };
        let credentials = payload.apply(None)?;
        self.accounts.save(&Record {
            identity: identity.clone(),
            credentials: Some(credentials),
        })?;
        Ok(identity)
    }

    async fn callback(&self) -> Result<Redirect> {
        loop {
            let (mut socket, _) = self.listener.accept().await?;
            let request =
                tokio::time::timeout(Duration::from_secs(3), read_callback(&mut socket)).await;
            let Ok(Ok(target)) = request else { continue };
            match parse_redirect(
                &target,
                &self.state,
                self.previous
                    .as_ref()
                    .map(|identity| identity.client_id.as_str()),
            ) {
                Callback::Skip => {
                    send_callback(
                        &mut socket,
                        400,
                        "This callback does not match the pending sign-in.",
                    )
                    .await
                }
                Callback::Denied => {
                    send_callback(
                        &mut socket,
                        400,
                        "ChatGPT sign-in was declined. Return to the terminal.",
                    )
                    .await;
                    bail!("ChatGPT sign-in was declined");
                }
                Callback::Accepted(redirect) => {
                    send_callback(
                        &mut socket,
                        200,
                        "Return to alsvth to finish connecting your account.",
                    )
                    .await;
                    return Ok(redirect);
                }
            }
        }
    }
}

struct Redirect {
    code: String,
    client_id: String,
}
enum Callback {
    Skip,
    Denied,
    Accepted(Redirect),
}

fn parse_redirect(target: &str, state: &str, prior_client: Option<&str>) -> Callback {
    let Some(query) = target.strip_prefix("/auth/callback?") else {
        return Callback::Skip;
    };
    let mut fields = std::collections::HashMap::new();
    for (name, value) in url::form_urlencoded::parse(query.as_bytes()) {
        if fields.insert(name, value).is_some() {
            return Callback::Skip;
        }
    }
    if fields
        .get("state")
        .is_none_or(|value| value.as_ref() != state)
    {
        return Callback::Skip;
    }
    if fields.contains_key("error") {
        return Callback::Denied;
    }
    let Some(code) = fields.remove("code").filter(|value| valid_token(value)) else {
        return Callback::Skip;
    };
    let issued = fields.remove("client_id");
    let client_id = match (issued.as_deref(), prior_client) {
        (Some(issued), Some(prior)) if issued != prior => return Callback::Denied,
        (Some(issued), _) => issued,
        (None, Some(prior)) => prior,
        _ => return Callback::Denied,
    };
    if !client_id.starts_with("oaiapp_")
        || !client_id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        || client_id.len() > 256
    {
        return Callback::Denied;
    }
    Callback::Accepted(Redirect {
        code: code.into_owned(),
        client_id: client_id.to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_binds_the_state_and_registration() {
        assert!(matches!(
            parse_redirect(
                "/auth/callback?state=wrong&code=fixture&client_id=oaiapp_a",
                "expected",
                None
            ),
            Callback::Skip
        ));
        assert!(matches!(
            parse_redirect(
                "/auth/callback?state=s&state=s&code=fixture&client_id=oaiapp_a",
                "s",
                None
            ),
            Callback::Skip
        ));
        assert!(matches!(
            parse_redirect("/auth/callback?state=s&code=fixture", "s", None),
            Callback::Denied
        ));
        assert!(matches!(
            parse_redirect(
                "/auth/callback?state=s&code=fixture&client_id=oaiapp_b",
                "s",
                Some("oaiapp_a")
            ),
            Callback::Denied
        ));
        let Callback::Accepted(valid) =
            parse_redirect("/auth/callback?state=s&code=fixture", "s", Some("oaiapp_a"))
        else {
            panic!("valid redirect was rejected")
        };
        assert_eq!(valid.client_id, "oaiapp_a");
        assert_eq!(valid.code, "fixture");
    }
}
