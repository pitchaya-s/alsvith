use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use anyhow::Result;

use crate::{Status, TOOL_SEARCH, ToolSearchMatch, ToolSpec, Tools, model::encoded_bytes};

use super::context::turn::TurnContext;

const RECENT_SEARCHES: usize = 8;
const MAX_DISCOVERED: usize = 12;
const MIN_HISTORY_BYTES: usize = 1024;

pub(super) struct ToolCatalog<'a> {
    specifications: &'a [ToolSpec],
    deferred: HashMap<&'a str, usize>,
    eager_bytes: usize,
}

pub(super) struct ToolOffer<'a> {
    pub(super) specs: Cow<'a, [ToolSpec]>,
    search_active: bool,
}

impl<'a> ToolCatalog<'a> {
    pub(super) fn new(tools: &dyn Tools, specifications: &'a [ToolSpec]) -> Result<Self> {
        let mut catalog = Self {
            specifications,
            deferred: HashMap::new(),
            eager_bytes: 2,
        };
        if specifications.iter().any(|tool| tool.name == TOOL_SEARCH) {
            for tool in specifications {
                let bytes = encoded_bytes(tool)? + 1;
                if tools.can_defer(&tool.name) {
                    catalog.deferred.insert(&tool.name, bytes);
                } else {
                    catalog.eager_bytes += bytes;
                }
            }
        }
        Ok(catalog)
    }

    pub(super) fn offer(&self, history: &TurnContext<'_>, budget: usize) -> ToolOffer<'a> {
        if self.deferred.is_empty() {
            return ToolOffer {
                specs: Cow::Borrowed(self.specifications),
                search_active: false,
            };
        }

        let available = budget.saturating_sub(self.eager_bytes);
        let mut remaining = available / 2;
        let single_tool_limit = available.saturating_sub(MIN_HISTORY_BYTES);
        let mut selected = HashSet::new();
        let matches = history
            .tool_results(TOOL_SEARCH)
            .filter(|result| result.status == Status::Completed)
            .take(RECENT_SEARCHES)
            .filter_map(|result| serde_json::from_str::<Vec<ToolSearchMatch>>(&result.content).ok())
            .flatten();
        for tool in matches {
            if let Some((name, &bytes)) = self.deferred.get_key_value(tool.name.as_str())
                && (bytes <= remaining || selected.is_empty() && bytes <= single_tool_limit)
                && selected.insert(*name)
            {
                remaining = remaining.saturating_sub(bytes);
                if selected.len() == MAX_DISCOVERED {
                    break;
                }
            }
        }

        let specs = self
            .specifications
            .iter()
            .filter(|tool| {
                !self.deferred.contains_key(tool.name.as_str())
                    || selected.contains(tool.name.as_str())
            })
            .cloned()
            .collect();
        ToolOffer {
            specs: Cow::Owned(specs),
            search_active: true,
        }
    }
}

impl ToolOffer<'_> {
    pub(super) fn withheld(&self, name: &str) -> bool {
        self.search_active && self.specs.iter().all(|tool| tool.name != name)
    }
}
