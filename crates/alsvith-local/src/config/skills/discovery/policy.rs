use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use anyhow::Result;

use super::{Library, Selector, Summary};
use crate::config::{SelectionDefault, skills::overrides::Target};

pub(super) struct Selection {
    default: SelectionDefault,
    include: Selectors,
    exclude: Selectors,
    pub(super) registered: Selectors,
    pub(super) groups: BTreeMap<String, Selectors>,
    overrides: Vec<(Selectors, bool)>,
}

impl Selection {
    pub(super) fn load(library: &Library) -> Result<Self> {
        library.overrides.validate(&library.settings)?;
        let include = Selectors::load(library, &library.settings.include)?;
        let exclude = Selectors::load(library, &library.settings.exclude)?;
        let mut registered = include.clone();
        registered.extend(&exclude);
        let groups = library
            .settings
            .groups
            .iter()
            .map(|(name, members)| {
                let members = Selectors::load(library, members)?;
                registered.extend(&members);
                Ok((name.clone(), members))
            })
            .collect::<Result<BTreeMap<_, _>>>()?;
        let overrides = library
            .overrides
            .iter()
            .filter_map(|(target, enabled)| {
                let targets = match target {
                    Target::Group(group) => groups.get(group)?.clone(),
                    Target::File(path) => Selectors {
                        paths: [path.clone()].into(),
                        ..Selectors::default()
                    },
                };
                Some((targets, enabled))
            })
            .collect();
        Ok(Self {
            default: library.settings.default,
            include,
            exclude,
            registered,
            groups,
            overrides,
        })
    }

    pub(super) fn allows(&self, name: &str, source: &Path) -> bool {
        if let Some((_, enabled)) = self
            .overrides
            .iter()
            .rev()
            .find(|(matches, _)| matches.matches(name, source))
        {
            return *enabled;
        }
        !self.exclude.matches(name, source)
            && (self.default == SelectionDefault::On || self.include.matches(name, source))
    }

    pub(super) fn selected(&self, selector: Option<Selector<'_>>, summary: &Summary) -> bool {
        match selector {
            Some(Selector::Name(name)) => name == summary.name,
            Some(Selector::Group(name)) => {
                self.groups[name].matches(&summary.name, &summary.source)
            }
            _ => true,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Selectors {
    names: BTreeSet<String>,
    pub(super) paths: BTreeSet<PathBuf>,
}

impl Selectors {
    fn load(library: &Library, selectors: &[String]) -> Result<Self> {
        let mut resolved = Self::default();
        for selector in library
            .settings
            .expand(selectors.iter().map(String::as_str))?
        {
            match selector {
                Selector::Name(name) => {
                    resolved.names.insert(name.into());
                }
                Selector::Path(path) => {
                    resolved.paths.insert(library.source_path(path)?);
                }
                Selector::Group(_) => unreachable!("group selectors are expanded before matching"),
            }
        }
        Ok(resolved)
    }

    fn extend(&mut self, other: &Self) {
        self.names.extend(other.names.iter().cloned());
        self.paths.extend(other.paths.iter().cloned());
    }

    pub(super) fn matches(&self, name: &str, source: &Path) -> bool {
        self.names.contains(name) || self.paths.contains(source)
    }
}
