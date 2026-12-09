use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

use alsvith_local::matching::fuzzy_score;
use tokio::task::AbortHandle;

/// Completions listed under the draft, with the highlighted row.
pub(super) struct Suggestions<'a> {
    pub rows: Vec<Suggestion<'a>>,
    pub selected: usize,
}

pub(super) struct Suggestion<'a> {
    /// What the draft receives, such as `/model` or `src/main.rs`.
    pub text: Cow<'a, str>,
    pub label: &'a str,
}

/// Workspace paths offered while the word at the cursor starts with `@`.
#[derive(Default)]
pub(super) struct Mentions {
    /// The text after `@` that `paths` answers, or that a search is running for.
    query: Option<String>,
    paths: Vec<PathBuf>,
    /// The highlighted row. It is empty after the user dismisses the menu for this query.
    selected: Option<usize>,
    request: u64,
    search: Option<AbortHandle>,
}

impl Mentions {
    pub(super) fn query(&self) -> Option<&str> {
        self.query.as_deref()
    }

    /// Number the next search, so that results of an earlier one can be told apart.
    pub(super) fn next_request(&mut self) -> u64 {
        self.request += 1;
        self.request
    }

    /// Record the numbered search for `query`. Earlier results stay listed while they still
    /// match.
    pub(super) fn begin(&mut self, query: String, search: AbortHandle) {
        if let Some(earlier) = self.search.replace(search) {
            earlier.abort();
        }
        self.paths.retain(|path| {
            path.to_str()
                .is_some_and(|path| fuzzy_score(path, &query).is_some())
        });
        self.query = Some(query);
        self.selected = Some(0);
    }

    /// Accept the results of the latest search and ignore those of an earlier one.
    pub(super) fn loaded(&mut self, request: u64, paths: Vec<PathBuf>) -> bool {
        if request != self.request {
            return false;
        }
        self.paths = paths;
        self.search = None;
        true
    }

    pub(super) fn clear(&mut self) {
        if let Some(search) = self.search.take() {
            search.abort();
        }
        // A result already on its way must not match a later search.
        *self = Self {
            request: self.request,
            ..Self::default()
        };
    }

    pub(super) fn select(&mut self, selected: Option<usize>) {
        self.selected = selected;
    }

    pub(super) fn selected(&self) -> Option<&Path> {
        let selected = self.selected?.min(self.paths.len().checked_sub(1)?);
        Some(&self.paths[selected])
    }

    pub(super) fn menu(&self) -> Option<Suggestions<'_>> {
        let selected = self.selected?.min(self.paths.len().checked_sub(1)?);
        Some(Suggestions {
            rows: self
                .paths
                .iter()
                .map(|path| Suggestion {
                    text: path.to_string_lossy(),
                    label: "",
                })
                .collect(),
            selected,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(mentions: &mut Mentions, query: &str) -> u64 {
        let request = mentions.next_request();
        let search = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .spawn(async {})
            .abort_handle();
        mentions.begin(query.into(), search);
        request
    }

    fn listed(mentions: &Mentions) -> Vec<String> {
        mentions.menu().map_or_else(Vec::new, |menu| {
            menu.rows.iter().map(|row| row.text.to_string()).collect()
        })
    }

    #[test]
    fn keeps_matching_rows_while_a_narrower_search_runs() {
        let mut mentions = Mentions::default();
        let first = begin(&mut mentions, "s");
        assert!(mentions.loaded(first, vec!["src/main.rs".into(), "notes.md".into()]));
        assert_eq!(listed(&mentions), ["src/main.rs", "notes.md"]);

        let second = begin(&mut mentions, "src");
        assert_eq!(listed(&mentions), ["src/main.rs"]);
        assert!(!mentions.loaded(first, vec!["stale.md".into()]));
        assert!(mentions.loaded(second, vec!["src/lib.rs".into(), "src/main.rs".into()]));
        assert_eq!(listed(&mentions), ["src/lib.rs", "src/main.rs"]);
    }

    #[test]
    fn a_dismissed_menu_returns_for_the_next_query() {
        let mut mentions = Mentions::default();
        let first = begin(&mut mentions, "m");
        mentions.loaded(first, vec!["main.rs".into(), "mod.rs".into()]);
        mentions.select(Some(9));
        assert_eq!(mentions.selected(), Some(Path::new("mod.rs")));
        mentions.select(None);
        assert!(mentions.menu().is_none() && mentions.selected().is_none());
        begin(&mut mentions, "ma");
        assert_eq!(mentions.selected(), Some(Path::new("main.rs")));
    }

    #[test]
    fn a_cleared_menu_ignores_the_search_it_stopped() {
        let mut mentions = Mentions::default();
        let stopped = begin(&mut mentions, "m");
        mentions.clear();
        assert!(mentions.query().is_none() && mentions.menu().is_none());
        let current = begin(&mut mentions, "n");
        assert!(!mentions.loaded(stopped, vec!["main.rs".into()]));
        assert!(mentions.loaded(current, vec!["notes.md".into()]));
    }
}
