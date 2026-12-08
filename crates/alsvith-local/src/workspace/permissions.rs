use std::path::{Component, Path, PathBuf};

use crate::config::WorkspacePaths;
use alsvith_core::Rule;
use anyhow::{Context, Result, ensure};
use globset::{GlobBuilder, GlobMatcher};

#[derive(Default)]
pub(super) struct Permissions {
    layers: Vec<Vec<Pattern>>,
}

struct Pattern {
    matcher: GlobMatcher,
    read: Option<Rule>,
    edit: Option<Rule>,
}

#[derive(Clone, Copy)]
pub(super) enum Access {
    Read,
    Edit,
}

impl Permissions {
    pub(super) fn compile(policy: &WorkspacePaths) -> Result<Self> {
        let layers = policy
            .layers()
            .iter()
            .filter(|layer| !layer.is_empty())
            .map(|layer| {
                layer.iter().map(|entry| {
                    let pattern = &entry.pattern;
                    let normal = normal_path(Path::new(pattern))
                        .filter(|path| !path.as_os_str().is_empty() && pattern.len() <= 256 && !pattern.contains('\\'))
                        .with_context(|| format!("workspace permission pattern {pattern:?} must be a workspace-relative glob of at most 256 bytes"))?;
                    ensure!(entry.read.is_some() || entry.edit.is_some(),
                        "workspace permission pattern {pattern:?} needs a read or edit rule");
                    let matcher = GlobBuilder::new(normal.to_str().context("non-UTF-8 workspace glob")?).literal_separator(true).backslash_escape(false)
                        .build().with_context(|| format!("invalid workspace permission pattern {pattern:?}"))?
                        .compile_matcher();
                    Ok(Pattern { matcher, read: entry.read, edit: entry.edit })
                }).collect::<Result<_>>()
            })
            .collect::<Result<_>>()?;
        Ok(Self { layers })
    }

    pub(super) fn rule(&self, path: &Path, effect: Access) -> Rule {
        if self.layers.is_empty() {
            return Rule::Allow;
        }
        let Some(path) = normal_path(path) else {
            return Rule::Deny;
        };
        self.layers.iter().fold(Rule::Allow, |limit, layer| {
            let decision = layer
                .iter()
                .rev()
                .find_map(|entry| {
                    let rule = match effect {
                        Access::Read => entry.read,
                        Access::Edit => entry.edit,
                    }?;
                    entry.matcher.is_match(&path).then_some(rule)
                })
                .unwrap_or(Rule::Allow);
            limit.intersect(decision)
        })
    }
}

pub(crate) fn normal_path(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().len() > 1024
        || path
            .to_str()?
            .chars()
            .any(crate::tools::unsafe_display_character)
    {
        return None;
    }
    let mut normal = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => normal.push(name),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(normal)
}
