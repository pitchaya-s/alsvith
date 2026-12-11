//! Language servers that answer `code_lookup`: where code is defined, implemented and used,
//! hover text, symbols, and diagnostics for workspace files.

mod render;
mod rpc;

use std::{
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{process::Command, sync::Mutex};
use url::Url;

use crate::{
    config::{EditDiagnostics, LanguageServer, ProcessSettings},
    workspace::Workspace,
};

/// Variables a server that runs outside the sandbox keeps from Alsvith's environment.
const PASSED_VARIABLES: &[&str] = &[
    "HOME",
    "LANG",
    "LC_ALL",
    "PATH",
    "TMPDIR",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
];
/// How long a server that has just started has to report the work it begins, such as
/// reading the project, before questions stop waiting for it.
const START_GRACE: Duration = Duration::from_secs(2);
/// Documents a server keeps open before Alsvith closes them all.
const MAX_OPEN_DOCUMENTS: usize = 256;
/// The most files one edit's result reports on. A larger patch is better checked by a command.
const MAX_EDIT_REPORTS: usize = 8;

/// What the model asks about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Operation {
    Definition,
    Implementation,
    References,
    Hover,
    Symbols,
    WorkspaceSymbols,
    Diagnostics,
}

impl Operation {
    pub(crate) const NAMES: [&str; 7] = [
        "definition",
        "implementation",
        "references",
        "hover",
        "symbols",
        "workspace_symbols",
        "diagnostics",
    ];

    fn needs_position(self) -> bool {
        matches!(
            self,
            Self::Definition | Self::Implementation | Self::References | Self::Hover
        )
    }

    /// The request, and the capability the server must announce for it.
    fn method(self) -> (&'static str, &'static str) {
        match self {
            Self::Definition => ("textDocument/definition", "definitionProvider"),
            Self::Implementation => ("textDocument/implementation", "implementationProvider"),
            Self::References => ("textDocument/references", "referencesProvider"),
            Self::Hover => ("textDocument/hover", "hoverProvider"),
            Self::Symbols => ("textDocument/documentSymbol", "documentSymbolProvider"),
            Self::WorkspaceSymbols => ("workspace/symbol", "workspaceSymbolProvider"),
            Self::Diagnostics => ("textDocument/diagnostic", "diagnosticProvider"),
        }
    }

    pub(crate) fn describe(self) -> &'static str {
        match self {
            Self::Definition => "find definitions",
            Self::Implementation => "find implementations",
            Self::References => "find references",
            Self::Hover => "describe code",
            Self::Symbols => "list a file's symbols",
            Self::WorkspaceSymbols => "search symbols",
            Self::Diagnostics => "report diagnostics",
        }
    }
}

/// One question for a language server.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lookup {
    pub operation: Operation,
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub column: Option<u32>,
    #[serde(default)]
    pub query: Option<String>,
}

impl Lookup {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            !self.path.trim().is_empty() && self.path.len() <= 4096,
            "path names a workspace file"
        );
        if self.operation.needs_position() {
            ensure!(
                self.line.is_some_and(|line| line >= 1),
                "{} needs the line, counted from 1",
                self.operation.describe()
            );
        }
        ensure!(
            self.symbol
                .as_ref()
                .is_none_or(|symbol| !symbol.trim().is_empty() && symbol.len() <= 256),
            "symbol is the text on the line to ask about"
        );
        ensure!(
            self.column.is_none_or(|column| column >= 1),
            "column counts from 1"
        );
        if self.operation == Operation::WorkspaceSymbols {
            ensure!(
                self.query
                    .as_ref()
                    .is_some_and(|query| !query.trim().is_empty() && query.len() <= 256),
                "workspace_symbols needs a query"
            );
        }
        Ok(())
    }
}

/// The language servers of one conversation. Each starts the first time it is needed and
/// stops when the last copy is dropped.
#[derive(Clone)]
pub(crate) struct LanguageServers {
    inner: Arc<Inner>,
}

struct Inner {
    configured: BTreeMap<String, LanguageServer>,
    process: Arc<ProcessSettings>,
    running: Mutex<HashMap<String, Arc<Server>>>,
}

impl LanguageServers {
    pub(crate) fn new(
        configured: &BTreeMap<String, LanguageServer>,
        process: Arc<ProcessSettings>,
    ) -> Self {
        let configured = configured
            .iter()
            .filter(|(_, server)| server.enabled)
            .map(|(name, server)| (name.clone(), server.clone()))
            .collect();
        Self {
            inner: Arc::new(Inner {
                configured,
                process,
                running: Mutex::default(),
            }),
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.inner.configured.is_empty()
    }

    /// The extensions the servers serve, in order.
    pub(crate) fn extensions(&self) -> Vec<String> {
        let mut extensions: Vec<_> = self
            .inner
            .configured
            .values()
            .flat_map(|server| server.extensions.iter().cloned())
            .collect();
        extensions.sort();
        extensions
    }

    /// The server for a file, by its extension.
    pub(crate) fn serving(&self, path: &str) -> Result<(&str, &LanguageServer)> {
        let extension = Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        self.inner
            .configured
            .iter()
            .find(|(_, server)| server.extensions.iter().any(|served| served == extension))
            .map(|(name, server)| (name.as_str(), server))
            .with_context(|| {
                let served = self
                    .extensions()
                    .iter()
                    .map(|extension| format!(".{extension}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "no language server reads {path}. The configured servers read {served} files"
                )
            })
    }

    /// Answer a question about a workspace file.
    pub(crate) async fn lookup(&self, workspace: &Workspace, lookup: &Lookup) -> Result<String> {
        lookup.validate()?;
        let open = self.open(workspace, &lookup.path).await?;
        if lookup.operation == Operation::Diagnostics {
            return Ok(match open.diagnostics().await? {
                Some(items) => render::diagnostics(&lookup.path, &items, &open.text),
                None => format!(
                    "The {} language server reported no diagnostics for {} within {} seconds.",
                    open.name, lookup.path, open.config.diagnostics_seconds
                ),
            });
        }
        let (method, capability) = lookup.operation.method();
        ensure!(
            open.server.supports(capability),
            "the {} language server cannot {}",
            open.name,
            lookup.operation.describe()
        );
        let text = &open.text;
        let document = json!({"uri": open.uri});
        let params = match lookup.operation {
            Operation::Symbols | Operation::Diagnostics => json!({"textDocument": document}),
            Operation::WorkspaceSymbols => json!({"query": lookup.query}),
            Operation::References => json!({
                "textDocument": document,
                "position": position(text, lookup)?,
                "context": {"includeDeclaration": true},
            }),
            _ => json!({"textDocument": document, "position": position(text, lookup)?}),
        };
        let limit = Duration::from_secs(open.config.request_seconds.into());
        let answer = open
            .server
            .connection
            .request(method, params, limit)
            .await?;
        let places = render::Places::new(&open.root, workspace);
        Ok(match lookup.operation {
            Operation::Definition | Operation::Implementation | Operation::References => {
                places.locations(&answer, lookup.operation == Operation::References)
            }
            Operation::Hover => render::hover(&answer),
            Operation::Symbols => render::symbols(&lookup.path, &answer),
            Operation::WorkspaceSymbols => places.workspace_symbols(&answer),
            Operation::Diagnostics => unreachable!("diagnostics are answered above"),
        })
    }

    /// What the servers find in files the model has just changed, as notes for the end of the
    /// edit's result. Each server reports at the level its `after_edit` names, and files no
    /// server reads are skipped.
    pub(crate) async fn after_edit(&self, workspace: &Workspace, paths: &[String]) -> String {
        let mut report = String::new();
        for path in paths.iter().take(MAX_EDIT_REPORTS) {
            let Ok((name, config)) = self.serving(path) else {
                continue;
            };
            let Some(lowest) = config.after_edit.lowest_severity() else {
                continue;
            };
            let kinds = match config.after_edit {
                EditDiagnostics::Warnings => "errors or warnings",
                _ => "errors",
            };
            let checked = async {
                let open = self.open(workspace, path).await?;
                let items = open.diagnostics().await?;
                anyhow::Ok((open.text, items))
            };
            let note = match checked.await {
                Err(error) => {
                    format!("The {name} language server could not check {path}: {error:#}")
                }
                Ok((_, None)) => format!(
                    "The {name} language server had not checked {path} within {} seconds.",
                    config.diagnostics_seconds
                ),
                Ok((text, Some(items))) => {
                    let found: Vec<Value> = items
                        .into_iter()
                        .filter(|item| render::severity(item) <= lowest)
                        .collect();
                    if found.is_empty() {
                        format!("The {name} language server reports no {kinds} in {path}.")
                    } else {
                        format!(
                            "The {name} language server reports these {kinds} in {path} after this change:\n{}",
                            render::diagnostics(path, &found, &text)
                        )
                    }
                }
            };
            report.push_str("\n\n[");
            report.push_str(&note);
            report.push(']');
        }
        report
    }

    /// Show the server that reads `path` the file as it is now, starting the server when needed
    /// and waiting while it reads the project.
    async fn open<'a>(&'a self, workspace: &Workspace, path: &str) -> Result<Open<'a>> {
        let relative = Path::new(path);
        workspace.validate_path(relative)?;
        let text = workspace.read(relative)?;
        let (name, config) = self.serving(path)?;
        let root = workspace
            .root()
            .canonicalize()
            .context("resolve the workspace folder")?;
        let server = self.server(name, config, &root).await?;
        let uri = Url::from_file_path(root.join(relative))
            .map_err(|()| anyhow::anyhow!("{path} has no file address"))?
            .to_string();
        let extension = relative
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        let (version, seen) = server
            .show(&uri, &config.language(name, extension), &text)
            .await?;
        server
            .connection
            .settle(server.grace, server.ready_by)
            .await;
        Ok(Open {
            name,
            config,
            server,
            root,
            uri,
            text,
            version,
            seen,
        })
    }

    /// The running server, started now when it is not running.
    async fn server(
        &self,
        name: &str,
        config: &LanguageServer,
        root: &Path,
    ) -> Result<Arc<Server>> {
        let mut running = self.inner.running.lock().await;
        if let Some(server) = running.get(name)
            && !server.connection.stopped()
        {
            return Ok(server.clone());
        }
        running.remove(name);
        let server = Arc::new(
            Server::start(config, root, &self.inner.process)
                .await
                .with_context(|| format!("the {name} language server did not start"))?,
        );
        running.insert(name.to_owned(), server.clone());
        Ok(server)
    }
}

/// A file as one server was just shown it.
struct Open<'a> {
    name: &'a str,
    config: &'a LanguageServer,
    server: Arc<Server>,
    root: PathBuf,
    uri: String,
    text: String,
    version: i64,
    seen: u64,
}

impl Open<'_> {
    /// The server's diagnostics for the file, or `None` when it reports none in time.
    async fn diagnostics(&self) -> Result<Option<Vec<Value>>> {
        let (method, capability) = Operation::Diagnostics.method();
        if self.server.supports(capability) {
            let limit = Duration::from_secs(self.config.request_seconds.into());
            let answer = self
                .server
                .connection
                .request(method, json!({"textDocument": {"uri": self.uri}}), limit)
                .await?;
            let items = answer
                .get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            return Ok(Some(items));
        }
        // The server publishes diagnostics on its own after it reads a changed file.
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(self.config.diagnostics_seconds.into());
        let published = self
            .server
            .connection
            .diagnostics(&self.uri, self.version, self.seen, deadline)
            .await;
        match published {
            Some(items) => Ok(Some(items)),
            None if self.server.connection.stopped() => {
                bail!("{}", self.server.connection.stopped_reason())
            }
            None => Ok(None),
        }
    }
}

/// A started language server.
struct Server {
    connection: Arc<rpc::Connection>,
    capabilities: Value,
    /// Until then, questions wait while the server reports work such as indexing.
    ready_by: tokio::time::Instant,
    /// Until then, a server that has reported nothing is given time to begin its work.
    grace: tokio::time::Instant,
    /// The version and contents of each document the server was shown.
    documents: Mutex<HashMap<String, (i64, u64)>>,
    /// Killed when the server is dropped.
    _child: tokio::process::Child,
}

impl Server {
    async fn start(
        config: &LanguageServer,
        root: &Path,
        process: &ProcessSettings,
    ) -> Result<Self> {
        let mut command = if config.contained {
            crate::tools::process::language_server_command(
                root,
                &config.command,
                &config.writable,
                &config.env,
                process,
            )?
        } else {
            let mut command = Command::new(&config.command[0]);
            command.args(&config.command[1..]).env_clear();
            for variable in PASSED_VARIABLES {
                if let Some(value) = std::env::var_os(variable) {
                    command.env(variable, value);
                }
            }
            command.envs(&config.env).current_dir(root);
            command
        };
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command
            .spawn()
            .with_context(|| format!("could not run {}", config.command[0]))?;
        let (Some(input), Some(output), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            bail!("the server's input and output could not be connected");
        };
        let root_uri = Url::from_directory_path(root)
            .map_err(|()| anyhow::anyhow!("the workspace folder has no file address"))?
            .to_string();
        let folder_name = root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace");
        let folders = json!([{"uri": root_uri, "name": folder_name}]);
        let connection = rpc::Connection::new(
            input,
            output,
            errors,
            config.settings.clone().unwrap_or(Value::Null),
            folders.clone(),
        );
        let started = tokio::time::Instant::now();
        let ready_by = started + Duration::from_secs(config.start_seconds.into());
        let limit = Duration::from_secs(config.start_seconds.into());
        let initialized = connection
            .request(
                "initialize",
                json!({
                    "processId": std::process::id(),
                    "clientInfo": {"name": "alsvith", "version": env!("CARGO_PKG_VERSION")},
                    "rootUri": root_uri,
                    "rootPath": root,
                    "workspaceFolders": folders,
                    "initializationOptions": config.initialization_options,
                    "capabilities": client_capabilities(),
                }),
                limit,
            )
            .await?;
        connection.notify("initialized", json!({})).await?;
        if let Some(settings) = &config.settings {
            connection
                .notify(
                    "workspace/didChangeConfiguration",
                    json!({"settings": settings}),
                )
                .await?;
        }
        Ok(Self {
            connection,
            capabilities: initialized
                .get("capabilities")
                .cloned()
                .unwrap_or(Value::Null),
            ready_by,
            grace: started + START_GRACE,
            documents: Mutex::default(),
            _child: child,
        })
    }

    fn supports(&self, capability: &str) -> bool {
        match self.capabilities.get(capability) {
            None | Some(Value::Null | Value::Bool(false)) => false,
            Some(_) => true,
        }
    }

    /// Show the server a document as it is now. Returns its version and how much the server
    /// had said before it was shown.
    async fn show(&self, uri: &str, language: &str, text: &str) -> Result<(i64, u64)> {
        let mut hasher = DefaultHasher::new();
        text.hash(&mut hasher);
        let digest = hasher.finish();
        let mut documents = self.documents.lock().await;
        let seen = self.connection.seen();
        if let Some((version, shown)) = documents.get_mut(uri) {
            if *shown != digest {
                *version += 1;
                *shown = digest;
                self.connection
                    .notify(
                        "textDocument/didChange",
                        json!({
                            "textDocument": {"uri": uri, "version": *version},
                            "contentChanges": [{"text": text}],
                        }),
                    )
                    .await?;
            }
            return Ok((*version, seen));
        }
        if documents.len() >= MAX_OPEN_DOCUMENTS {
            for (open, _) in documents.drain() {
                self.connection
                    .notify(
                        "textDocument/didClose",
                        json!({"textDocument": {"uri": open}}),
                    )
                    .await?;
                self.connection.forget(&open);
            }
        }
        documents.insert(uri.to_owned(), (1, digest));
        self.connection
            .notify(
                "textDocument/didOpen",
                json!({"textDocument": {
                    "uri": uri, "languageId": language, "version": 1, "text": text,
                }}),
            )
            .await?;
        Ok((1, seen))
    }
}

/// What Alsvith understands of the server's answers.
fn client_capabilities() -> Value {
    json!({
        "general": {"positionEncodings": ["utf-16"]},
        "textDocument": {
            "synchronization": {"dynamicRegistration": false, "didSave": false},
            "definition": {"linkSupport": true},
            "implementation": {"linkSupport": true},
            "references": {},
            "hover": {"contentFormat": ["markdown", "plaintext"]},
            "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
            "publishDiagnostics": {"versionSupport": true},
            "diagnostic": {"dynamicRegistration": false},
        },
        "workspace": {
            "workspaceFolders": true,
            "configuration": true,
            "symbol": {},
        },
        "window": {"workDoneProgress": true},
        "experimental": {"serverStatusNotification": true},
    })
}

/// The position the question is about, in the UTF-16 units servers count by default.
fn position(text: &str, lookup: &Lookup) -> Result<Value> {
    let number = lookup.line.unwrap_or(1);
    let line = text
        .split('\n')
        .nth(number as usize - 1)
        .with_context(|| format!("{} has no line {number}", lookup.path))?
        .trim_end_matches('\r');
    let column = match (&lookup.symbol, lookup.column) {
        (Some(symbol), _) => {
            let start = find_word(line, symbol).with_context(|| {
                format!(
                    "line {number} of {} does not contain {symbol:?}",
                    lookup.path
                )
            })?;
            line[..start].chars().count()
        }
        (None, Some(column)) => {
            let column = column as usize - 1;
            ensure!(
                column <= line.chars().count(),
                "line {number} of {} is shorter than column {}",
                lookup.path,
                column + 1
            );
            column
        }
        (None, None) => line
            .chars()
            .take_while(|character| character.is_whitespace())
            .count(),
    };
    let character: usize = line.chars().take(column).map(char::len_utf16).sum();
    Ok(json!({"line": number - 1, "character": character}))
}

/// Where `symbol` starts on the line, preferring a whole word over part of a longer one.
fn find_word(line: &str, symbol: &str) -> Option<usize> {
    let word = |character: char| character.is_alphanumeric() || character == '_';
    let mut first = None;
    for (start, _) in line.match_indices(symbol) {
        first.get_or_insert(start);
        let before = line[..start].chars().next_back();
        let after = line[start + symbol.len()..].chars().next();
        if !before.is_some_and(word) && !after.is_some_and(word) {
            return Some(start);
        }
    }
    first
}

/// Where a file the server named is, relative to the workspace when it is inside.
fn relative_to(root: &Path, uri: &str) -> Option<(PathBuf, bool)> {
    let path = Url::parse(uri).ok()?.to_file_path().ok()?;
    match path.strip_prefix(root) {
        Ok(relative) => Some((relative.to_path_buf(), true)),
        Err(_) => Some((path, false)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(line: u32, symbol: Option<&str>, column: Option<u32>) -> Lookup {
        Lookup {
            operation: Operation::Hover,
            path: "src/main.rs".into(),
            line: Some(line),
            symbol: symbol.map(str::to_owned),
            column,
            query: None,
        }
    }

    #[test]
    fn positions_count_utf16_units_from_a_symbol_or_column() {
        let text = "fn main() {\n    let größe = sum(1);\r\n}\n";
        assert_eq!(
            position(text, &lookup(2, Some("sum"), None)).unwrap(),
            json!({"line": 1, "character": 16})
        );
        assert_eq!(
            position(text, &lookup(2, None, None)).unwrap(),
            json!({"line": 1, "character": 4})
        );
        assert_eq!(
            position(text, &lookup(1, None, Some(4))).unwrap(),
            json!({"line": 0, "character": 3})
        );
        let emoji = "let x = \"🦀\"; call();";
        assert_eq!(
            position(emoji, &lookup(1, Some("call"), None)).unwrap(),
            json!({"line": 0, "character": 14})
        );
        let summed = "let total = summary(sum);";
        assert_eq!(
            position(summed, &lookup(1, Some("sum"), None)).unwrap(),
            json!({"line": 0, "character": 20})
        );
        for (wrong, expected) in [
            (lookup(9, None, None), "has no line 9"),
            (lookup(2, Some("missing"), None), "does not contain"),
            (lookup(1, None, Some(80)), "shorter than column 80"),
        ] {
            let error = position(text, &wrong).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn questions_name_what_they_need() {
        let mut question = lookup(1, None, None);
        question.validate().unwrap();
        question.line = None;
        assert!(question.validate().is_err());
        question.operation = Operation::Symbols;
        question.validate().unwrap();
        question.operation = Operation::WorkspaceSymbols;
        assert!(question.validate().is_err());
        question.query = Some("Parser".into());
        question.validate().unwrap();
    }
}
