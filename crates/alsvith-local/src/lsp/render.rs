//! Language server answers as text for the model.

use std::{cell::RefCell, collections::HashMap, fmt::Write, path::Path};

use serde_json::Value;

use crate::workspace::Workspace;

/// The most places, symbols or diagnostics listed in one answer.
const MAX_ITEMS: usize = 200;
/// The longest answer, in bytes.
const MAX_ANSWER: usize = 32 * 1024;
/// The longest line of code quoted with a place.
const MAX_QUOTE: usize = 160;

/// Names places the server returned, with the line of code at each place in the workspace.
pub(super) struct Places<'a> {
    root: &'a Path,
    workspace: &'a Workspace,
    /// Each workspace file's lines, or `None` when it cannot be read.
    files: RefCell<HashMap<std::path::PathBuf, Option<Vec<String>>>>,
}

impl<'a> Places<'a> {
    pub(super) fn new(root: &'a Path, workspace: &'a Workspace) -> Self {
        Self {
            root,
            workspace,
            files: RefCell::default(),
        }
    }

    /// `path:line:column: code` for a place inside the workspace, and the path alone outside.
    fn place(&self, uri: &str, range: Option<&Value>) -> Option<String> {
        let (path, inside) = super::relative_to(self.root, uri)?;
        let line = range
            .and_then(|range| range.pointer("/start/line"))
            .and_then(Value::as_u64)
            .unwrap_or_default() as usize;
        let units = range
            .and_then(|range| range.pointer("/start/character"))
            .and_then(Value::as_u64)
            .unwrap_or_default();
        if !inside {
            return Some(format!("{}:{}", outside(&path), line + 1));
        }
        let mut files = self.files.borrow_mut();
        let lines = files.entry(path.clone()).or_insert_with(|| {
            self.workspace
                .read(&path)
                .ok()
                .map(|text| text.split('\n').map(str::to_owned).collect())
        });
        let code = lines.as_ref().and_then(|lines| lines.get(line));
        Some(match code {
            Some(code) => {
                let code = code.trim_end_matches('\r');
                format!(
                    "{}:{}:{}: {}",
                    path.display(),
                    line + 1,
                    column(code, units) + 1,
                    quote(code.trim())
                )
            }
            None => format!("{}:{}", path.display(), line + 1),
        })
    }

    /// Definitions, implementations or references.
    pub(super) fn locations(&self, answer: &Value, references: bool) -> String {
        let items: Vec<&Value> = match answer {
            Value::Array(items) => items.iter().collect(),
            Value::Null => Vec::new(),
            single => vec![single],
        };
        let places: Vec<String> = items
            .iter()
            .filter_map(|item| {
                // A LocationLink names its target, and a Location names itself.
                let uri = item
                    .get("targetUri")
                    .or_else(|| item.get("uri"))?
                    .as_str()?;
                let range = item
                    .get("targetSelectionRange")
                    .or_else(|| item.get("range"));
                self.place(uri, range)
            })
            .collect();
        if places.is_empty() {
            return if references {
                "The language server found no references.".into()
            } else {
                "The language server found no definition.".into()
            };
        }
        listed(places)
    }

    /// Project symbols matching a query.
    pub(super) fn workspace_symbols(&self, answer: &Value) -> String {
        let symbols = answer.as_array().map_or(&[][..], Vec::as_slice);
        let lines: Vec<String> = symbols
            .iter()
            .filter_map(|symbol| {
                let name = symbol.get("name")?.as_str()?;
                let kind = kind(symbol.get("kind"));
                let location = symbol.get("location")?;
                let uri = location.get("uri")?.as_str()?;
                let place = self.place(uri, location.get("range"))?;
                let place = place.split(": ").next().unwrap_or(&place).to_owned();
                Some(format!("{kind} {name} · {place}"))
            })
            .collect();
        if lines.is_empty() {
            return "The language server found no matching symbols.".into();
        }
        listed(lines)
    }
}

/// A path outside the workspace, with the home folder shortened.
fn outside(path: &Path) -> String {
    match std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

/// The character at `units` UTF-16 units into the line.
fn column(line: &str, units: u64) -> usize {
    let mut counted = 0;
    for (index, character) in line.chars().enumerate() {
        if counted >= units {
            return index;
        }
        counted += character.len_utf16() as u64;
    }
    line.chars().count()
}

fn quote(code: &str) -> String {
    match code.char_indices().nth(MAX_QUOTE) {
        Some((end, _)) => format!("{}…", &code[..end]),
        None => code.to_owned(),
    }
}

/// Up to `MAX_ITEMS` lines, saying how many more there are.
fn listed(lines: Vec<String>) -> String {
    let total = lines.len();
    let mut text = String::new();
    for line in lines.into_iter().take(MAX_ITEMS) {
        if text.len() + line.len() > MAX_ANSWER {
            break;
        }
        text.push_str(&line);
        text.push('\n');
    }
    let shown = text.lines().count();
    if shown < total {
        let _ = write!(text, "[{} more not shown]", total - shown);
    }
    text.trim_end().to_owned()
}

fn limited(text: &str) -> String {
    if text.len() <= MAX_ANSWER {
        return text.to_owned();
    }
    let mut end = MAX_ANSWER;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n[The rest is not shown]", &text[..end])
}

/// Hover text, such as a type and its documentation.
pub(super) fn hover(answer: &Value) -> String {
    let contents = answer.get("contents");
    let text = match contents {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Object(markup)) => markup
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|part| match part {
                Value::String(text) => Some(text.clone()),
                Value::Object(marked) => {
                    let value = marked.get("value")?.as_str()?;
                    let language = marked
                        .get("language")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    Some(format!("```{language}\n{value}\n```"))
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n\n"),
        _ => String::new(),
    };
    match text.trim() {
        "" => "The language server has nothing to say about this place.".into(),
        text => limited(text),
    }
}

/// A file's symbols as an outline.
pub(super) fn symbols(path: &str, answer: &Value) -> String {
    let mut lines = Vec::new();
    for symbol in answer.as_array().map_or(&[][..], Vec::as_slice) {
        outline(symbol, 0, &mut lines);
    }
    if lines.is_empty() {
        return format!("The language server found no symbols in {path}.");
    }
    listed(lines)
}

fn outline(symbol: &Value, depth: usize, lines: &mut Vec<String>) {
    let Some(name) = symbol.get("name").and_then(Value::as_str) else {
        return;
    };
    // A DocumentSymbol has a range of its own, and SymbolInformation has a location.
    let line = symbol
        .pointer("/selectionRange/start/line")
        .or_else(|| symbol.pointer("/range/start/line"))
        .or_else(|| symbol.pointer("/location/range/start/line"))
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let detail = symbol
        .get("detail")
        .and_then(Value::as_str)
        .filter(|detail| !detail.is_empty())
        .map(|detail| format!(" {}", quote(detail)))
        .unwrap_or_default();
    lines.push(format!(
        "{}{} {name}{detail} · line {}",
        "  ".repeat(depth),
        kind(symbol.get("kind")),
        line + 1
    ));
    for child in symbol
        .get("children")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        outline(child, depth + 1, lines);
    }
}

/// Errors, warnings and notes for a file, most severe first.
/// A diagnostic's severity: 1 for an error through 4 for a hint. A server that leaves it out
/// leaves the choice to the client, which counts it as an error.
pub(super) fn severity(item: &Value) -> u64 {
    item.get("severity").and_then(Value::as_u64).unwrap_or(1)
}

pub(super) fn diagnostics(path: &str, items: &[Value], text: &str) -> String {
    if items.is_empty() {
        return format!("The language server reports no problems in {path}.");
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut sorted: Vec<&Value> = items.iter().collect();
    sorted.sort_by_key(|item| {
        (
            severity(item),
            item.pointer("/range/start/line").and_then(Value::as_u64),
        )
    });
    let listed_items = sorted
        .into_iter()
        .map(|item| {
            let line = item
                .pointer("/range/start/line")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            let units = item
                .pointer("/range/start/character")
                .and_then(Value::as_u64)
                .unwrap_or_default();
            let character = lines
                .get(line as usize)
                .map_or(units as usize, |code| column(code, units));
            let severity = match item.get("severity").and_then(Value::as_u64) {
                Some(2) => "warning",
                Some(3) => "information",
                Some(4) => "hint",
                _ => "error",
            };
            let message = item
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .trim()
                .replace('\n', " ");
            let code = match item.get("code") {
                Some(Value::String(code)) => format!(" [{code}]"),
                Some(Value::Number(code)) => format!(" [{code}]"),
                _ => String::new(),
            };
            let source = item
                .get("source")
                .and_then(Value::as_str)
                .map(|source| format!(" ({source})"))
                .unwrap_or_default();
            format!(
                "{path}:{}:{}: {severity}: {message}{code}{source}",
                line + 1,
                character + 1
            )
        })
        .collect();
    listed(listed_items)
}

/// The name of an LSP symbol kind.
fn kind(kind: Option<&Value>) -> &'static str {
    const KINDS: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum member",
        "struct",
        "event",
        "operator",
        "type parameter",
    ];
    kind.and_then(Value::as_u64)
        .and_then(|kind| KINDS.get((kind as usize).checked_sub(1)?))
        .copied()
        .unwrap_or("symbol")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn answers_read_as_places_outlines_and_problems() {
        let outline_answer = json!([{
            "name": "Parser", "kind": 23, "detail": "struct Parser",
            "range": {"start": {"line": 3, "character": 0}},
            "selectionRange": {"start": {"line": 3, "character": 11}},
            "children": [{
                "name": "parse", "kind": 6,
                "range": {"start": {"line": 9, "character": 4}},
            }],
        }]);
        assert_eq!(
            symbols("src/parse.rs", &outline_answer),
            "struct Parser struct Parser · line 4\n  method parse · line 10"
        );
        assert_eq!(
            symbols("src/parse.rs", &json!([])),
            "The language server found no symbols in src/parse.rs."
        );

        let problems = [
            json!({"severity": 2, "message": "unused variable", "range": {"start": {"line": 0, "character": 4}}}),
            json!({"severity": 1, "message": "mismatched types\nexpected u8", "code": "E0308",
                   "source": "rustc", "range": {"start": {"line": 1, "character": 2}}}),
        ];
        assert_eq!(
            diagnostics("src/main.rs", &problems, "let x = 1;\n🦀 y"),
            "src/main.rs:2:2: error: mismatched types expected u8 [E0308] (rustc)\n\
             src/main.rs:1:5: warning: unused variable"
        );

        assert_eq!(
            hover(&json!({"contents": {"kind": "markdown", "value": "```rust\nfn parse()\n```"}})),
            "```rust\nfn parse()\n```"
        );
        assert_eq!(
            hover(&json!({"contents": [{"language": "rust", "value": "u8"}, "A byte."]})),
            "```rust\nu8\n```\n\nA byte."
        );
        assert!(hover(&Value::Null).contains("nothing to say"));

        let many: Vec<String> = (0..MAX_ITEMS + 5)
            .map(|index| format!("item {index}"))
            .collect();
        let shown = listed(many);
        assert!(shown.ends_with("[5 more not shown]"), "{shown}");
        assert_eq!(kind(Some(&json!(12))), "function");
        assert_eq!(kind(Some(&json!(99))), "symbol");
    }
}
