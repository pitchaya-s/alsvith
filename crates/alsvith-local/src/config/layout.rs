use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU16,
    ops::Range,
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Ui, validate_id};

pub const BUILTIN_LAYOUTS: &[&str] = &[
    "adaptive",
    "conversation",
    "compact",
    "split",
    "focus",
    "transcript",
];
const CHROME_PANELS: &[&str] = &["header", "status", "hints"];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GridLayout {
    pub columns: Vec<Track>,
    pub rows: Vec<Track>,
    pub panels: BTreeMap<String, PanelPlacement>,
    #[serde(default)]
    pub column_gap: u16,
    #[serde(default)]
    pub row_gap: u16,
    #[serde(default)]
    pub min_width: u16,
    #[serde(default)]
    pub min_height: u16,
    #[serde(default = "default_layout")]
    pub fallback: String,
}

fn default_layout() -> String {
    "conversation".into()
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Track {
    Cells(NonZeroU16),
    Automatic(AutomaticTrack),
    Flexible(FlexibleTrack),
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomaticTrack {
    Content,
    Fill,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FlexibleTrack {
    pub fill: NonZeroU16,
    #[serde(default = "one")]
    pub min: NonZeroU16,
}

impl Track {
    pub fn content(self) -> bool {
        matches!(self, Self::Automatic(AutomaticTrack::Content))
    }

    pub fn minimum(self) -> u16 {
        match self {
            Self::Cells(cells) => cells.get(),
            Self::Automatic(AutomaticTrack::Content) => 0,
            Self::Automatic(AutomaticTrack::Fill) => 1,
            Self::Flexible(track) => track.min.get(),
        }
    }

    pub fn weight(self) -> u16 {
        match self {
            Self::Automatic(AutomaticTrack::Fill) => 1,
            Self::Flexible(track) => track.fill.get(),
            _ => 0,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PanelPlacement {
    pub row: NonZeroU16,
    pub column: NonZeroU16,
    #[serde(default = "one")]
    pub row_span: NonZeroU16,
    #[serde(default = "one")]
    pub column_span: NonZeroU16,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<String>,
}

impl PanelPlacement {
    pub fn rows(&self) -> Range<usize> {
        track_range(self.row, self.row_span)
    }

    pub fn columns(&self) -> Range<usize> {
        track_range(self.column, self.column_span)
    }
}

fn one() -> NonZeroU16 {
    NonZeroU16::MIN
}

fn track_range(first: NonZeroU16, length: NonZeroU16) -> Range<usize> {
    let start = usize::from(first.get() - 1);
    start..start + usize::from(length.get())
}

pub(super) fn validate(ui: &Ui) -> Result<()> {
    ensure!(
        ui.has_layout(&ui.layout),
        "unknown UI layout {:?}",
        ui.layout
    );
    for (name, layout) in &ui.layouts {
        validate_id(name)?;
        ensure!(
            !BUILTIN_LAYOUTS.contains(&name.as_str()),
            "ui.layouts.{name} is a built-in layout name"
        );
        layout
            .validate(ui)
            .with_context(|| format!("ui.layouts.{name}"))?;
        let mut chain = BTreeSet::from([name.as_str()]);
        let mut fallback = layout.fallback.as_str();
        while let Some(next) = ui.layouts.get(fallback) {
            ensure!(
                chain.insert(fallback),
                "ui.layouts.{name} has a fallback cycle at {fallback:?}"
            );
            fallback = &next.fallback;
        }
        ensure!(
            ui.has_layout(fallback),
            "ui.layouts.{name} has unknown fallback layout {fallback:?}"
        );
    }
    Ok(())
}

impl GridLayout {
    fn validate(&self, ui: &Ui) -> Result<()> {
        ensure!(
            !self.columns.is_empty() && !self.rows.is_empty(),
            "provide rows and columns"
        );
        ensure!(
            !self.columns.iter().any(|track| track.content()),
            "content tracks are supported only for rows"
        );
        ensure!(
            self.panels.contains_key("transcript") && self.panels.contains_key("composer"),
            "place both the transcript and composer"
        );
        for (name, panel) in &self.panels {
            validate_id(name)?;
            let rows = panel.rows();
            let columns = panel.columns();
            ensure!(
                rows.end <= self.rows.len() && columns.end <= self.columns.len(),
                "panel {name:?} extends beyond the grid"
            );
            let has_content_row = self.rows[rows.clone()].iter().any(|track| track.content());
            ensure!(
                !has_content_row || (rows.len() == 1 && name != "transcript"),
                "panel {name:?} needs fixed or flexible rows for its span"
            );
            let builtin = CHROME_PANELS.contains(&name.as_str())
                || matches!(name.as_str(), "transcript" | "composer");
            ensure!(
                !builtin || panel.components.is_empty(),
                "panel {name:?} uses its built-in content"
            );
            ensure!(
                builtin || name == "inspector" || !panel.components.is_empty(),
                "panel {name:?} needs a list of components"
            );
            for component in &panel.components {
                ensure!(
                    ui.presentation.components.contains_key(component),
                    "panel {name:?} references unknown component {component:?}"
                );
            }
            for (other_name, other) in self.panels.range::<String, _>(..name) {
                ensure!(
                    !intersects(rows.clone(), other.rows())
                        || !intersects(columns.clone(), other.columns()),
                    "panels {other_name:?} and {name:?} overlap"
                );
            }
        }
        Ok(())
    }
}

fn intersects(a: Range<usize>, b: Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}
