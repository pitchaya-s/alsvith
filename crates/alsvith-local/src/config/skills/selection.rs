use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    config::{SelectionDefault, list, validate_id},
    tools::unsafe_display_character,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Discovery {
    pub default: SelectionDefault,
    #[serde(deserialize_with = "list")]
    pub include: Vec<String>,
    #[serde(deserialize_with = "list")]
    pub exclude: Vec<String>,
    pub paths: Paths,
    pub groups: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Paths {
    #[serde(deserialize_with = "list")]
    pub user: Vec<PathBuf>,
    #[serde(deserialize_with = "list")]
    pub workspace: Vec<PathBuf>,
}

impl Discovery {
    pub(in crate::config) fn validate(&self) -> Result<()> {
        for (field, paths, allow_absolute) in [
            ("skills.paths.user", &self.paths.user, true),
            ("skills.paths.workspace", &self.paths.workspace, false),
        ] {
            ensure!(paths.len() <= 16, "{field} accepts at most 16 directories");
            for path in paths {
                ensure!(
                    path.to_str().is_some_and(valid_selector_text)
                        && path.components().all(|component| {
                            matches!(component, Component::Normal(_) | Component::CurDir)
                                || allow_absolute
                                    && path.is_absolute()
                                    && matches!(
                                        component,
                                        Component::RootDir | Component::Prefix(_)
                                    )
                        })
                        && path
                            .components()
                            .any(|component| matches!(component, Component::Normal(_))),
                    "{field} contains an invalid directory {path:?}"
                );
            }
        }
        for (field, selectors) in [
            ("skills.include", &self.include),
            ("skills.exclude", &self.exclude),
        ] {
            ensure!(
                selectors.len() <= 128,
                "{field} accepts at most 128 selectors"
            );
            for selector in selectors {
                Selector::parse(selector)?;
            }
            self.expand(selectors.iter().map(String::as_str))?;
        }
        ensure!(
            self.groups.len() <= 64,
            "skills.groups accepts at most 64 groups"
        );
        for (name, members) in &self.groups {
            validate_id(name)?;
            ensure!(
                members.len() <= 128,
                "skill group {name:?} has more than 128 members"
            );
            self.expand(members.iter().map(String::as_str))?;
        }
        Ok(())
    }

    pub(super) fn expand<'a>(
        &'a self,
        selectors: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<Selector<'a>>> {
        let mut active = BTreeSet::new();
        let mut visited = BTreeSet::new();
        let mut result = Vec::new();
        for value in selectors {
            self.expand_selector(value, &mut active, &mut visited, &mut result)?;
        }
        Ok(result)
    }

    fn expand_selector<'a>(
        &'a self,
        value: &'a str,
        active: &mut BTreeSet<&'a str>,
        visited: &mut BTreeSet<&'a str>,
        result: &mut Vec<Selector<'a>>,
    ) -> Result<()> {
        let selector = Selector::parse(value)?;
        let Selector::Group(name) = selector else {
            if visited.insert(value) {
                result.push(selector);
            }
            return Ok(());
        };
        ensure!(active.len() < 16, "skill groups nest at most 16 levels");
        ensure!(active.insert(name), "cyclic skill group @{name}");
        if visited.insert(value) {
            let members = self
                .groups
                .get(name)
                .with_context(|| format!("unknown skill group @{name}"))?;
            for member in members {
                self.expand_selector(member, active, visited, result)?;
            }
        }
        active.remove(name);
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub enum Selector<'a> {
    Name(&'a str),
    Path(&'a Path),
    Group(&'a str),
}

impl<'a> Selector<'a> {
    pub fn parse(value: &'a str) -> Result<Self> {
        ensure!(valid_selector_text(value), "invalid skill selector");
        if let Some(name) = value.strip_prefix('@') {
            validate_id(name)?;
            return Ok(Self::Group(name));
        }
        let path = Path::new(value);
        if path.is_absolute()
            || value.contains(std::path::MAIN_SEPARATOR)
            || path.extension().is_some_and(|extension| extension == "md")
            || value == "."
        {
            ensure!(
                !path.components().any(|part| part == Component::ParentDir),
                "skill paths cannot contain parent traversal"
            );
            Ok(Self::Path(path))
        } else {
            validate_id(value)?;
            Ok(Self::Name(value))
        }
    }
}

fn valid_selector_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 1024 && !text.chars().any(unsafe_display_character)
}
