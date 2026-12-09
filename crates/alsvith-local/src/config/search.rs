use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

/// The search service behind the `web_search` tool.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchProvider {
    /// The Brave Search API.
    Brave,
    /// The Tavily search API.
    Tavily,
    /// A SearXNG instance with its JSON format turned on.
    Searxng,
}

impl SearchProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::Brave => "Brave Search",
            Self::Tavily => "Tavily",
            Self::Searxng => "SearXNG",
        }
    }

    fn default_endpoint(self) -> Option<&'static str> {
        match self {
            Self::Brave => Some("https://api.search.brave.com/res/v1/web/search"),
            Self::Tavily => Some("https://api.tavily.com/search"),
            Self::Searxng => None,
        }
    }
}

/// Settings for searching the web from a conversation.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct WebSearch {
    /// The search service. Unset leaves the `web_search` tool unavailable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<SearchProvider>,
    /// The search endpoint. Brave and Tavily have one by default. SearXNG needs one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    /// `env:NAME` or `keyring:NAME` for the service's API key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credential: Option<String>,
    /// Results a search returns when the model does not ask for a number.
    pub results: u8,
    /// Seconds one search may take.
    pub timeout_seconds: u16,
}

impl Default for WebSearch {
    fn default() -> Self {
        Self {
            provider: None,
            endpoint: None,
            credential: None,
            results: 5,
            timeout_seconds: 15,
        }
    }
}

/// The most results one search returns.
pub const MAX_SEARCH_RESULTS: u8 = 10;

impl WebSearch {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            (1..=MAX_SEARCH_RESULTS).contains(&self.results),
            "web_search.results must be between 1 and {MAX_SEARCH_RESULTS}"
        );
        ensure!(
            (1..=60).contains(&self.timeout_seconds),
            "web_search.timeout_seconds must be between 1 and 60"
        );
        if let Some(credential) = &self.credential {
            ensure!(
                credential.starts_with("env:") || credential.starts_with("keyring:"),
                "web_search.credential must be an env:NAME or keyring:NAME reference"
            );
        }
        let Some(provider) = self.provider else {
            return Ok(());
        };
        self.endpoint_url()?;
        ensure!(
            provider == SearchProvider::Searxng || self.credential.is_some(),
            "web_search.credential is required for {}",
            provider.label()
        );
        Ok(())
    }

    /// The address searches go to, checked like a model connection's address.
    pub fn endpoint_url(&self) -> Result<Url> {
        let provider = self
            .provider
            .ok_or_else(|| anyhow::anyhow!("web_search.provider is not set"))?;
        let endpoint = self
            .endpoint
            .as_deref()
            .or(provider.default_endpoint())
            .ok_or_else(|| {
                anyhow::anyhow!("web_search.endpoint is required for {}", provider.label())
            })?;
        let url = Url::parse(endpoint)
            .map_err(|_| anyhow::anyhow!("web_search.endpoint must be an absolute URL"))?;
        ensure!(
            url.host().is_some()
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "web_search.endpoint must have a host and no credentials, query or fragment"
        );
        let loopback = match url.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            _ => false,
        };
        ensure!(
            url.scheme() == "https" || (url.scheme() == "http" && loopback),
            "web_search.endpoint must use HTTPS or an explicit HTTP loopback IP"
        );
        Ok(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search(provider: SearchProvider) -> WebSearch {
        WebSearch {
            provider: Some(provider),
            ..WebSearch::default()
        }
    }

    #[test]
    fn search_is_off_until_a_provider_is_chosen() {
        assert!(WebSearch::default().validate().is_ok());
        assert!(WebSearch::default().endpoint_url().is_err());
    }

    #[test]
    fn hosted_services_need_a_key_and_searxng_needs_an_address() {
        let brave = search(SearchProvider::Brave);
        assert!(brave.validate().is_err());
        let brave = WebSearch {
            credential: Some("env:BRAVE_API_KEY".into()),
            ..brave
        };
        assert!(brave.validate().is_ok());
        assert_eq!(
            brave.endpoint_url().unwrap().as_str(),
            "https://api.search.brave.com/res/v1/web/search"
        );
        let searxng = search(SearchProvider::Searxng);
        assert!(searxng.validate().is_err());
        let searxng = WebSearch {
            endpoint: Some("http://127.0.0.1:8888/search".into()),
            ..searxng
        };
        assert!(searxng.validate().is_ok());
    }

    #[test]
    fn search_settings_stay_within_their_limits() {
        let searxng = |endpoint: &str| WebSearch {
            endpoint: Some(endpoint.into()),
            ..search(SearchProvider::Searxng)
        };
        for endpoint in [
            "http://search.example/search",
            "https://user:secret@search.example/search",
            "https://search.example/search?q=x",
            "search.example/search",
        ] {
            assert!(searxng(endpoint).validate().is_err(), "{endpoint}");
        }
        assert!(searxng("https://search.example/search").validate().is_ok());
        assert!(searxng("http://[::1]:8888/search").validate().is_ok());
        let tuned = |results, timeout_seconds| WebSearch {
            results,
            timeout_seconds,
            ..searxng("https://search.example/search")
        };
        assert!(tuned(0, 15).validate().is_err());
        assert!(tuned(11, 15).validate().is_err());
        assert!(tuned(10, 0).validate().is_err());
        assert!(tuned(10, 61).validate().is_err());
        assert!(tuned(10, 60).validate().is_ok());
        let literal = WebSearch {
            credential: Some("a-literal-key".into()),
            ..searxng("https://search.example/search")
        };
        assert!(literal.validate().is_err());
    }
}
