use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    time::Duration,
};

use alsvith_core::{Action, ActionContext, ActionResult, Effect, Plan};
use anyhow::{Context, Result, bail, ensure};
use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::{Client, header};
use serde::Deserialize;
use serde_json::Value;
use url::{Host, Url};

const MAX_RESPONSE: usize = 512 * 1024;
const MAX_CONTENT: usize = 20 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
}

pub(super) fn prepare(arguments: Value) -> Result<Box<dyn Action>> {
    let request: Fetch = super::arguments(arguments)?;
    Ok(Box::new(FetchAction::prepare(&request.url)?))
}

pub(super) struct FetchAction {
    url: Url,
    plan: Plan,
}

impl FetchAction {
    pub(super) fn prepare(url: &str) -> Result<Self> {
        let url = public_url(url)?;
        let plan = Plan {
            effect: Effect::PublicFetch,
            target: url.as_str().to_owned(),
            preview: "GET this URL over HTTPS. The destination receives the URL. Redirects are disabled and bounded response text may be sent to the selected model.".into(),
        };
        Ok(Self { url, plan })
    }

    async fn fetch(&self) -> Result<String> {
        let mut client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(8));
        if let Some(Host::Domain(domain)) = self.url.host() {
            let addresses: Vec<SocketAddr> = tokio::net::lookup_host((domain, 443))
                .await
                .map_err(|_| anyhow::anyhow!("could not resolve public host"))?
                .take(33)
                .collect();
            ensure!(
                !addresses.is_empty()
                    && addresses.len() <= 32
                    && addresses.iter().all(|addr| public(addr.ip())),
                "host did not resolve only to permitted public addresses"
            );
            client = client.resolve_to_addrs(domain, &addresses);
        }
        let response = client
            .build()?
            .get(self.url.clone())
            .header(
                header::ACCEPT,
                "text/plain, text/markdown, text/html, application/json",
            )
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("public HTTPS request failed"))?;
        let status = response.status();
        if status.is_redirection() {
            bail!(
                "public fetch stopped at a redirect. The original URL was the approved destination"
            );
        }
        ensure!(
            status.is_success(),
            "public endpoint returned HTTP {status}"
        );
        let content_type = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .unwrap_or_default()
            .to_owned();
        ensure!(
            matches!(
                content_type.as_str(),
                "text/plain" | "text/markdown" | "text/html" | "text/csv" | "application/json"
            ),
            "public endpoint did not return a supported text type"
        );
        if let Some(size) = response.content_length() {
            ensure!(
                size <= MAX_RESPONSE as u64,
                "public response is larger than 512 KiB"
            );
        }
        let mut body = Vec::new();
        let mut stream = response.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|_| anyhow::anyhow!("public response was interrupted"))?;
            ensure!(
                body.len() + chunk.len() <= MAX_RESPONSE,
                "public response is larger than 512 KiB"
            );
            body.extend_from_slice(&chunk);
        }
        let text = if content_type == "text/html" {
            tokio::task::spawn_blocking(move || html2text::from_read(body.as_slice(), 100))
                .await?
                .map_err(|_| anyhow::anyhow!("could not extract readable HTML"))?
        } else {
            String::from_utf8(body).context("public response is not UTF-8")?
        };
        if text.len() > MAX_CONTENT {
            Ok(format!(
                "{}\n[public response excerpt truncated]",
                &text[..text.floor_char_boundary(MAX_CONTENT)]
            ))
        } else {
            Ok(text)
        }
    }
}

pub(super) fn public_url(value: &str) -> Result<Url> {
    ensure!(
        value.len() <= 2048 && !value.chars().any(char::is_control),
        "invalid fetch URL"
    );
    let url = Url::parse(value).map_err(|_| anyhow::anyhow!("invalid fetch URL"))?;
    ensure!(
        url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "fetch requires a public HTTPS URL on port 443 without credentials or a fragment"
    );
    match url.host().context("URL has no host")? {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.');
            ensure!(
                name.contains('.') && !name.ends_with(".localhost") && !name.ends_with(".local"),
                "fetch requires a public domain name"
            );
        }
        Host::Ipv4(ip) => ensure!(public(IpAddr::V4(ip)), "address is not public"),
        Host::Ipv6(ip) => ensure!(public(IpAddr::V6(ip)), "address is not public"),
    }
    Ok(url)
}

pub(super) fn normalized_host(url: &Url) -> Option<&str> {
    url.host_str().map(|host| host.trim_end_matches('.'))
}

#[async_trait]
impl Action for FetchAction {
    fn plan(&self) -> &Plan {
        &self.plan
    }

    async fn execute(self: Box<Self>, ActionContext { cancel, .. }: ActionContext) -> ActionResult {
        let result = tokio::select! {
            _ = cancel.cancelled() => return ActionResult::Rejected("public fetch stopped".into()),
            result = tokio::time::timeout(Duration::from_secs(20), self.fetch()) => result,
        };
        match result {
            Ok(Ok(content)) => ActionResult::Completed {
                content,
                source: self.url.to_string(),
                images: Vec::new(),
            },
            Ok(Err(error)) => ActionResult::Rejected(error.to_string()),
            Err(_) => ActionResult::Rejected("public fetch timed out".into()),
        }
    }
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(address) => public_ipv4(address),
        IpAddr::V6(address) => {
            let blocks = address.segments();
            blocks[0] & 0xe000 == 0x2000
                && !(blocks[0] == 0x2001 && (blocks[1] < 0x0200 || blocks[1] == 0x0db8))
                && blocks[0] != 0x2002
                && blocks[0] != 0x3fff
        }
    }
}

fn public_ipv4(address: Ipv4Addr) -> bool {
    !matches!(
        address.octets(),
        [0 | 10 | 127 | 224..=255, _, _, _]
            | [100, 64..=127, _, _]
            | [169, 254, _, _]
            | [172, 16..=31, _, _]
            | [192, 0, 0 | 2, _]
            | [192, 88, 99, _]
            | [192, 168, _, _]
            | [198, 18 | 19, _, _]
            | [198, 51, 100, _]
            | [203, 0, 113, _]
    )
}
