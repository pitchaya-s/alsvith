use std::{collections::BTreeSet, str::FromStr};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArchiveView {
    #[default]
    Active,
    Archived,
    All,
}

impl ArchiveView {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Archived => "archived",
            Self::All => "all",
        }
    }
}

impl FromStr for ArchiveView {
    type Err = &'static str;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        match value {
            "active" => Ok(Self::Active),
            "archived" => Ok(Self::Archived),
            "all" => Ok(Self::All),
            _ => Err("choose active, archived or all"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SessionOrganization {
    pub title: Option<String>,
    pub folder: Option<String>,
    pub tags: BTreeSet<String>,
    pub archived_at: Option<String>,
}

impl SessionOrganization {
    pub fn archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

pub enum SessionEdit {
    Rename(Option<String>),
    Move(Option<String>),
    Tag(Vec<String>),
    Untag(Vec<String>),
    Archive(bool),
    Replace {
        title: Option<String>,
        folder: Option<String>,
        tags: Vec<String>,
        archived: bool,
    },
}

impl SessionEdit {
    pub(crate) fn apply(self, details: &mut SessionOrganization, now: String) -> Result<()> {
        let mut archived = details.archived();
        match self {
            Self::Rename(value) => details.title = value.as_deref().map(title).transpose()?,
            Self::Move(value) => details.folder = value.as_deref().map(folder).transpose()?,
            Self::Tag(values) => details.tags.extend(tags(&values)?),
            Self::Untag(values) => {
                let removed = tags(&values)?;
                details.tags.retain(|tag| !removed.contains(tag));
            }
            Self::Archive(value) => archived = value,
            Self::Replace {
                title: name,
                folder: path,
                tags: labels,
                archived: value,
            } => {
                details.title = name.as_deref().map(title).transpose()?;
                details.folder = path.as_deref().map(folder).transpose()?;
                details.tags = tags(&labels)?;
                archived = value;
            }
        }
        ensure!(
            details.tags.len() <= 32,
            "keep at most 32 tags per conversation"
        );
        if archived {
            details.archived_at.get_or_insert(now);
        } else {
            details.archived_at = None;
        }
        Ok(())
    }
}

fn title(value: &str) -> Result<String> {
    let value = value.trim();
    ensure!(
        !value.is_empty() && value.chars().count() <= 120 && !value.chars().any(char::is_control),
        "enter a title with 1 to 120 characters on one line"
    );
    Ok(value.to_owned())
}

pub(crate) fn folder(value: &str) -> Result<String> {
    let parts: Vec<_> = value.split('/').map(str::trim).collect();
    ensure!(
        value.chars().count() <= 180
            && !value.contains('\\')
            && !value.chars().any(char::is_control)
            && parts.iter().all(|part| !matches!(*part, "" | "." | "..")),
        "enter a folder path such as Research/Studio with up to 180 characters"
    );
    Ok(parts.join("/"))
}

pub(crate) fn tags(values: &[String]) -> Result<BTreeSet<String>> {
    ensure!(values.len() <= 32, "enter at most 32 tags");
    values
        .iter()
        .map(|value| {
            let value = value.trim().to_lowercase();
            ensure!(
                !value.is_empty()
                    && value.chars().count() <= 40
                    && !value.contains(',')
                    && !value.chars().any(char::is_control),
                "enter tags with 1 to 40 characters on one line and use commas to separate tags"
            );
            Ok(value)
        })
        .collect()
}
