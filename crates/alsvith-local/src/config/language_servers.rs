//! Language servers that answer the `code_lookup` tool.

use std::collections::BTreeMap;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One language server, started the first time the model asks about a file it serves.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageServer {
    #[serde(default = "enabled")]
    pub enabled: bool,
    /// The program and its arguments.
    pub command: Vec<String>,
    /// The file name extensions it serves, without the dot.
    pub extensions: Vec<String>,
    /// The language identifier sent for an extension. Others use the server's name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub languages: BTreeMap<String, String>,
    /// Sent with the first request, as the server documents them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initialization_options: Option<Value>,
    /// The answers to the server's questions about its settings, by section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Value>,
    /// Variables set for the server.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Run the server in the sandbox, which sees the workspace read-only and has no network.
    #[serde(default = "enabled")]
    pub contained: bool,
    /// Workspace folders a contained server can change, such as its build output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writable: Vec<String>,
    /// How long the first question waits while the server starts and reads the project.
    #[serde(default = "start_seconds")]
    pub start_seconds: u16,
    /// How long one answer may take.
    #[serde(default = "request_seconds")]
    pub request_seconds: u16,
    /// How long `diagnostics` waits for the server to check a file it was just shown.
    #[serde(default = "diagnostics_seconds")]
    pub diagnostics_seconds: u16,
    /// What the server reports to the model after the model changes a file it reads.
    #[serde(default)]
    pub after_edit: EditDiagnostics,
}

/// The problems a language server reports after the model changes a file.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EditDiagnostics {
    #[default]
    Errors,
    /// Errors and warnings.
    Warnings,
    Off,
}

impl EditDiagnostics {
    /// The least severe diagnostic to report, as the protocol numbers them from 1 for an error.
    pub(crate) fn lowest_severity(self) -> Option<u64> {
        match self {
            Self::Errors => Some(1),
            Self::Warnings => Some(2),
            Self::Off => None,
        }
    }
}

fn enabled() -> bool {
    true
}

fn start_seconds() -> u16 {
    60
}

fn request_seconds() -> u16 {
    20
}

fn diagnostics_seconds() -> u16 {
    5
}

impl LanguageServer {
    /// The language identifier for files with `extension`.
    pub(crate) fn language(&self, name: &str, extension: &str) -> String {
        self.languages
            .get(extension)
            .cloned()
            .unwrap_or_else(|| name.to_owned())
    }

    pub(crate) fn validate(&self, name: &str) -> Result<()> {
        let field = |key: &str| format!("language_servers.{name}.{key}");
        ensure!(
            !name.is_empty()
                && name.len() <= 64
                && name
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "_-".contains(character)),
            "language server names use letters, digits, '_' and '-', up to 64 characters"
        );
        ensure!(
            (1..=64).contains(&self.command.len())
                && !self.command[0].trim().is_empty()
                && self
                    .command
                    .iter()
                    .all(|part| part.len() <= 4096 && !part.chars().any(char::is_control)),
            "{} needs a program and up to 63 arguments on one line each",
            field("command")
        );
        ensure!(
            (1..=32).contains(&self.extensions.len())
                && self
                    .extensions
                    .iter()
                    .all(|extension| valid_extension(extension)),
            "{} lists 1 to 32 file name extensions without the dot, such as \"rs\"",
            field("extensions")
        );
        for (extension, language) in &self.languages {
            ensure!(
                self.extensions.contains(extension),
                "{} names {extension:?}, which is not under extensions",
                field("languages")
            );
            ensure!(
                !language.is_empty()
                    && language.len() <= 64
                    && !language.chars().any(char::is_control),
                "{} needs a language identifier for {extension:?}",
                field("languages")
            );
        }
        ensure!(
            self.env.len() <= 64
                && self.env.iter().all(|(name, value)| {
                    !name.is_empty()
                        && name.len() <= 128
                        && name
                            .chars()
                            .all(|character| character.is_ascii_alphanumeric() || character == '_')
                        && value.len() <= 16 * 1024
                        && !value.contains('\0')
                }),
            "{} takes up to 64 variables with names of letters, digits and '_'",
            field("env")
        );
        ensure!(
            self.writable.len() <= 32
                && self.writable.iter().all(|path| {
                    let path = std::path::Path::new(path);
                    !path.as_os_str().is_empty()
                        && path
                            .components()
                            .all(|part| matches!(part, std::path::Component::Normal(_)))
                }),
            "{} lists up to 32 folders inside the workspace, such as \"target\"",
            field("writable")
        );
        ensure!(
            self.contained || self.writable.is_empty(),
            "{} applies to a contained server",
            field("writable")
        );
        ensure!(
            (1..=600).contains(&self.start_seconds),
            "{} must be from 1 to 600",
            field("start_seconds")
        );
        ensure!(
            (1..=300).contains(&self.request_seconds),
            "{} must be from 1 to 300",
            field("request_seconds")
        );
        ensure!(
            self.diagnostics_seconds <= 120,
            "{} must be from 0 to 120",
            field("diagnostics_seconds")
        );
        Ok(())
    }
}

fn valid_extension(extension: &str) -> bool {
    !extension.is_empty()
        && extension.len() <= 16
        && extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-+".contains(character))
}

/// Check every server, and that no two serve the same extension.
pub(crate) fn validate(servers: &BTreeMap<String, LanguageServer>) -> Result<()> {
    ensure!(servers.len() <= 32, "configure at most 32 language servers");
    let mut served = BTreeMap::new();
    for (name, server) in servers {
        server.validate(name)?;
        if !server.enabled {
            continue;
        }
        for extension in &server.extensions {
            if let Some(other) = served.insert(extension.as_str(), name.as_str()) {
                anyhow::bail!(
                    "language servers {other:?} and {name:?} both serve .{extension} files. Disable one of them"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(extensions: &[&str]) -> LanguageServer {
        LanguageServer {
            enabled: true,
            command: vec!["rust-analyzer".into()],
            extensions: extensions.iter().map(|&text| text.to_owned()).collect(),
            languages: BTreeMap::new(),
            initialization_options: None,
            settings: None,
            env: BTreeMap::new(),
            contained: true,
            writable: vec!["target".into()],
            start_seconds: start_seconds(),
            request_seconds: request_seconds(),
            diagnostics_seconds: diagnostics_seconds(),
            after_edit: EditDiagnostics::default(),
        }
    }

    #[test]
    fn after_edit_reports_errors_by_default_and_can_be_widened_or_turned_off() {
        let read = |source: &str| -> LanguageServer {
            crate::config::read_lua(source, "language server").unwrap()
        };
        let base = "command = { 'rust-analyzer' }, extensions = { 'rs' }";
        let lowest = |source: &str| {
            read(&format!("return {{ {base}{source} }}"))
                .after_edit
                .lowest_severity()
        };
        assert_eq!(lowest(""), Some(1));
        assert_eq!(lowest(", after_edit = 'warnings'"), Some(2));
        assert_eq!(lowest(", after_edit = 'off'"), None);
        assert!(
            crate::config::read_lua::<LanguageServer>(
                &format!("return {{ {base}, after_edit = 'hints' }}"),
                "language server"
            )
            .is_err()
        );
    }

    #[test]
    fn servers_are_checked_and_cannot_share_an_extension() {
        let mut servers = BTreeMap::from([("rust".to_owned(), server(&["rs"]))]);
        validate(&servers).unwrap();
        assert_eq!(servers["rust"].language("rust", "rs"), "rust");

        servers.insert("other".into(), server(&["rs", "toml"]));
        let error = validate(&servers).unwrap_err().to_string();
        assert!(error.contains("both serve .rs files"), "{error}");
        servers.get_mut("other").unwrap().enabled = false;
        validate(&servers).unwrap();

        let mut typescript = server(&["ts", "tsx"]);
        typescript.languages = BTreeMap::from([("tsx".into(), "typescriptreact".into())]);
        typescript.validate("typescript").unwrap();
        assert_eq!(typescript.language("typescript", "tsx"), "typescriptreact");
        assert_eq!(typescript.language("typescript", "ts"), "typescript");

        for broken in [
            LanguageServer {
                extensions: vec![".rs".into()],
                ..server(&[])
            },
            LanguageServer {
                command: Vec::new(),
                ..server(&["rs"])
            },
            LanguageServer {
                writable: vec!["../outside".into()],
                ..server(&["rs"])
            },
            LanguageServer {
                contained: false,
                ..server(&["rs"])
            },
            LanguageServer {
                start_seconds: 0,
                ..server(&["rs"])
            },
            LanguageServer {
                languages: BTreeMap::from([("py".into(), "python".into())]),
                ..server(&["rs"])
            },
        ] {
            assert!(broken.validate("rust").is_err(), "{broken:?}");
        }
        assert!(server(&["rs"]).validate("bad name").is_err());
    }
}
