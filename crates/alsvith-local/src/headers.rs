//! HTTP headers that settings add to requests, as literal values or references to secrets.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

const MAX_HEADERS: usize = 16;
const MAX_NAME_BYTES: usize = 80;
const MAX_VALUE_BYTES: usize = 8192;
/// Headers that belong to the HTTP connection itself rather than to the service.
const TRANSPORT: &[&str] = &[
    "host",
    "accept",
    "accept-encoding",
    "content-type",
    "content-length",
    "connection",
    "transfer-encoding",
    "proxy-authorization",
    "proxy-connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
];

pub(crate) struct HeaderSettings<'a> {
    /// What the headers are for, as messages name it, such as "MCP".
    pub(crate) owner: &'static str,
    pub(crate) literal: &'a BTreeMap<String, String>,
    /// Header names mapped to `env:` or `keyring:` references.
    pub(crate) secret: &'a BTreeMap<String, String>,
}

impl HeaderSettings<'_> {
    /// Checks names, values and references. `reserved` says which names the settings may never
    /// use, and `taken` lists the headers that requests already carry.
    pub(crate) fn validate(
        &self,
        reserved: impl Fn(&str) -> bool,
        taken: &[&str],
        validate_reference: impl Fn(&str) -> Result<()>,
    ) -> Result<()> {
        let owner = self.owner;
        ensure!(
            self.literal.len() + self.secret.len() <= MAX_HEADERS,
            "configure at most {MAX_HEADERS} {owner} headers"
        );
        let mut names: BTreeSet<String> = taken.iter().map(|name| (*name).to_owned()).collect();
        let mut admit = |name: &str| -> Result<()> {
            let name = self.name(name)?;
            ensure!(
                !reserved(name.as_str()),
                "{owner} header {name} is reserved"
            );
            ensure!(
                names.insert(name.to_string()),
                "conflicting {owner} header {name}"
            );
            Ok(())
        };
        for (name, value) in self.literal {
            admit(name)?;
            self.value(value)?;
        }
        for (name, reference) in self.secret {
            admit(name)?;
            validate_reference(reference)?;
        }
        Ok(())
    }

    /// The headers with each secret read, and the secret values so that replies can be
    /// cleaned of them.
    pub(crate) fn resolve(&self) -> Result<(HeaderMap, Vec<String>)> {
        let mut headers = HeaderMap::new();
        for (name, value) in self.literal {
            headers.insert(self.name(name)?, self.value(value)?);
        }
        let mut secrets = Vec::with_capacity(self.secret.len());
        for (name, reference) in self.secret {
            let secret = crate::credentials::resolve(reference).map_err(|_| {
                anyhow::anyhow!("configured {} header credential is unavailable", self.owner)
            })?;
            let mut value = self.value(&secret)?;
            value.set_sensitive(true);
            headers.insert(self.name(name)?, value);
            secrets.push(secret);
        }
        Ok((headers, secrets))
    }

    fn name(&self, name: &str) -> Result<HeaderName> {
        let owner = self.owner;
        ensure!(
            name.len() <= MAX_NAME_BYTES,
            "{owner} header name exceeds {MAX_NAME_BYTES} bytes"
        );
        let name = HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("invalid {owner} header name"))?;
        ensure!(
            !TRANSPORT.contains(&name.as_str()),
            "{owner} header {name} is reserved"
        );
        Ok(name)
    }

    fn value(&self, value: &str) -> Result<HeaderValue> {
        let owner = self.owner;
        ensure!(
            value.len() <= MAX_VALUE_BYTES,
            "{owner} header value exceeds {MAX_VALUE_BYTES} bytes"
        );
        HeaderValue::from_str(value).map_err(|_| anyhow::anyhow!("invalid {owner} header value"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    fn check(literal: &[(&str, &str)], secret: &[(&str, &str)]) -> Result<()> {
        let (literal, secret) = (map(literal), map(secret));
        HeaderSettings {
            owner: "test",
            literal: &literal,
            secret: &secret,
        }
        .validate(
            |name| name == "x-own",
            &["authorization"],
            |reference| {
                ensure!(reference.starts_with("env:"), "bad reference");
                Ok(())
            },
        )
    }

    #[test]
    fn settings_may_not_repeat_reserved_taken_or_each_others_headers() {
        check(&[("X-Team", "research")], &[("X-Key", "env:KEY")]).unwrap();
        let error = |literal, secret| check(literal, secret).unwrap_err().to_string();
        assert_eq!(error(&[("Host", "a")], &[]), "test header host is reserved");
        assert_eq!(
            error(&[("X-Own", "a")], &[]),
            "test header x-own is reserved"
        );
        assert_eq!(
            error(&[], &[("Authorization", "env:KEY")]),
            "conflicting test header authorization"
        );
        assert_eq!(
            error(&[("x-key", "a")], &[("X-Key", "env:KEY")]),
            "conflicting test header x-key"
        );
        assert_eq!(error(&[("bad name", "a")], &[]), "invalid test header name");
        assert_eq!(
            error(&[("X-A", "line\nbreak")], &[]),
            "invalid test header value"
        );
        assert_eq!(error(&[], &[("X-Key", "KEY")]), "bad reference");
        let many: Vec<_> = (0..17).map(|n| (format!("x-{n}"), String::new())).collect();
        let many: Vec<_> = many.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        assert_eq!(error(&many, &[]), "configure at most 16 test headers");
    }
}
