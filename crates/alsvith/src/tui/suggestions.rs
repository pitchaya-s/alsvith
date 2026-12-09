use std::{borrow::Cow, path::PathBuf};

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

/// One row of the mention menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Mentioned {
    Path(PathBuf),
    /// An MCP resource by its mention `SERVER:NAME`, with its description.
    Resource {
        mention: String,
        label: String,
    },
}

impl Mentioned {
    fn text(&self) -> Cow<'_, str> {
        match self {
            Self::Path(path) => path.to_string_lossy(),
            Self::Resource { mention, .. } => Cow::Borrowed(mention),
        }
    }
}

/// Workspace paths and MCP resources offered while the word at the cursor starts with `@`.
#[derive(Default)]
pub(super) struct Mentions {
    /// The text after `@` that `rows` answers, or that a search is running for.
    query: Option<String>,
    rows: Vec<Mentioned>,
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
        self.rows
            .retain(|row| fuzzy_score(&row.text(), &query).is_some());
        self.query = Some(query);
        self.selected = Some(0);
    }

    /// Accept the results of the latest search and ignore those of an earlier one.
    pub(super) fn loaded(&mut self, request: u64, rows: Vec<Mentioned>) -> bool {
        if request != self.request {
            return false;
        }
        self.rows = rows;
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

    pub(super) fn selected(&self) -> Option<&Mentioned> {
        let selected = self.selected?.min(self.rows.len().checked_sub(1)?);
        Some(&self.rows[selected])
    }

    pub(super) fn menu(&self) -> Option<Suggestions<'_>> {
        let selected = self.selected?.min(self.rows.len().checked_sub(1)?);
        Some(Suggestions {
            rows: self
                .rows
                .iter()
                .map(|row| Suggestion {
                    text: row.text(),
                    label: match row {
                        Mentioned::Path(_) => "",
                        Mentioned::Resource { label, .. } => label,
                    },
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

    fn paths(paths: &[&str]) -> Vec<Mentioned> {
        paths
            .iter()
            .map(|path| Mentioned::Path(PathBuf::from(path)))
            .collect()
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
        assert!(mentions.loaded(first, paths(&["src/main.rs", "notes.md"])));
        assert_eq!(listed(&mentions), ["src/main.rs", "notes.md"]);

        let second = begin(&mut mentions, "src");
        assert_eq!(listed(&mentions), ["src/main.rs"]);
        assert!(!mentions.loaded(first, paths(&["stale.md"])));
        assert!(mentions.loaded(second, paths(&["src/lib.rs", "src/main.rs"])));
        assert_eq!(listed(&mentions), ["src/lib.rs", "src/main.rs"]);
    }

    #[test]
    fn a_dismissed_menu_returns_for_the_next_query() {
        let mut mentions = Mentions::default();
        let first = begin(&mut mentions, "m");
        mentions.loaded(first, paths(&["main.rs", "mod.rs"]));
        mentions.select(Some(9));
        assert_eq!(mentions.selected(), paths(&["mod.rs"]).first());
        mentions.select(None);
        assert!(mentions.menu().is_none() && mentions.selected().is_none());
        begin(&mut mentions, "ma");
        assert_eq!(mentions.selected(), paths(&["main.rs"]).first());
    }

    #[test]
    fn resources_are_listed_with_their_descriptions_and_narrowed_like_paths() {
        let mut mentions = Mentions::default();
        let first = begin(&mut mentions, "");
        let mut rows = vec![Mentioned::Resource {
            mention: "docs:plan".into(),
            label: "The release plan".into(),
        }];
        rows.extend(paths(&["notes.md"]));
        mentions.loaded(first, rows);
        let menu = mentions.menu().unwrap();
        assert_eq!(menu.rows[0].text, "docs:plan");
        assert_eq!(menu.rows[0].label, "The release plan");
        assert_eq!(menu.rows[1].label, "");
        begin(&mut mentions, "dplan");
        assert_eq!(listed(&mentions), ["docs:plan"]);
    }

    #[test]
    fn a_cleared_menu_ignores_the_search_it_stopped() {
        let mut mentions = Mentions::default();
        let stopped = begin(&mut mentions, "m");
        mentions.clear();
        assert!(mentions.query().is_none() && mentions.menu().is_none());
        let current = begin(&mut mentions, "n");
        assert!(!mentions.loaded(stopped, paths(&["main.rs"])));
        assert!(mentions.loaded(current, paths(&["notes.md"])));
    }
}
