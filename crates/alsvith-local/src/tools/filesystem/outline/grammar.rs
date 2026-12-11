use std::{path::Path, sync::LazyLock};

use tree_sitter_tags::{Error, TagsConfiguration};

type Grammar = LazyLock<Result<TagsConfiguration, Error>>;

static RUST: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_rust::LANGUAGE.into(),
        tree_sitter_rust::TAGS_QUERY,
        "",
    )
});
static PYTHON: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_python::LANGUAGE.into(),
        tree_sitter_python::TAGS_QUERY,
        "",
    )
});
static GO: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_go::LANGUAGE.into(),
        tree_sitter_go::TAGS_QUERY,
        "",
    )
});
static JAVASCRIPT: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_javascript::LANGUAGE.into(),
        tree_sitter_javascript::TAGS_QUERY,
        "",
    )
});
static TYPESCRIPT: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
        &typescript_tags(),
        "",
    )
});
static TSX: Grammar = LazyLock::new(|| {
    TagsConfiguration::new(
        tree_sitter_typescript::LANGUAGE_TSX.into(),
        &typescript_tags(),
        "",
    )
});

fn typescript_tags() -> String {
    format!(
        "{}\n{}",
        tree_sitter_javascript::TAGS_QUERY,
        tree_sitter_typescript::TAGS_QUERY
    )
}

pub(super) fn for_path(path: &Path) -> Option<&'static Grammar> {
    match path.extension()?.to_str()? {
        "rs" => Some(&RUST),
        "py" | "pyi" => Some(&PYTHON),
        "go" => Some(&GO),
        "js" | "jsx" | "mjs" | "cjs" => Some(&JAVASCRIPT),
        "ts" | "mts" | "cts" => Some(&TYPESCRIPT),
        "tsx" => Some(&TSX),
        _ => None,
    }
}
