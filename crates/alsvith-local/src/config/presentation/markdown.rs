use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use super::text::{BlockFormat, BlockSize, Marker, StyleSpec, validate_marker};

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Markdown {
    pub enabled: bool,
    pub render_markdown_fences: bool,
    pub body: StyleSpec,
    pub paragraphs: BlockFormat,
    pub headings: Headings,
    pub code_blocks: CodeBlocks,
    pub tables: Tables,
    pub block_quotes: BlockQuotes,
    pub lists: Lists,
    pub horizontal_rules: HorizontalRules,
    pub links: Links,
    pub inline_code: StyleSpec,
    pub strong: StyleSpec,
    pub emphasis: StyleSpec,
    pub strikethrough: StyleSpec,
}

impl Default for Markdown {
    fn default() -> Self {
        Self {
            enabled: true,
            render_markdown_fences: true,
            body: StyleSpec::default(),
            paragraphs: BlockFormat::default(),
            headings: Headings::default(),
            code_blocks: CodeBlocks::default(),
            tables: Tables::default(),
            block_quotes: BlockQuotes::default(),
            lists: Lists::default(),
            horizontal_rules: HorizontalRules::default(),
            links: Links::default(),
            inline_code: StyleSpec::default(),
            strong: StyleSpec::default(),
            emphasis: StyleSpec::default(),
            strikethrough: StyleSpec::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Headings {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub levels: BTreeMap<Heading, BlockFormat>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Heading {
    H1,
    H2,
    H3,
    H4,
    H5,
    H6,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct CodeBlocks {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub show_language: bool,
    pub language_style: StyleSpec,
    pub highlight_keywords: bool,
    pub keyword_style: StyleSpec,
    pub line_numbers: bool,
    pub line_number_style: StyleSpec,
}

impl Default for CodeBlocks {
    fn default() -> Self {
        Self {
            style: StyleSpec::default(),
            size: BlockSize::default(),
            show_language: true,
            language_style: StyleSpec::default(),
            highlight_keywords: true,
            keyword_style: StyleSpec::default(),
            line_numbers: false,
            line_number_style: StyleSpec::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TableLayout {
    #[default]
    Auto,
    Stacked,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum TableBorder {
    #[default]
    Rounded,
    Minimal,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Tables {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub header_style: StyleSpec,
    pub border_style: StyleSpec,
    pub layout: TableLayout,
    pub border: TableBorder,
    pub column_padding: u8,
    pub min_column_width: u16,
    pub header_rule: bool,
    pub in_markdown_fences: bool,
}

impl Default for Tables {
    fn default() -> Self {
        Self {
            style: StyleSpec::default(),
            size: BlockSize::default(),
            header_style: StyleSpec::default(),
            border_style: StyleSpec::default(),
            layout: TableLayout::Auto,
            border: TableBorder::Rounded,
            column_padding: 1,
            min_column_width: 6,
            header_rule: true,
            in_markdown_fences: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct BlockQuotes {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub marker: Marker,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Lists {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub bullets: Vec<String>,
    pub ordered_suffix: String,
    pub checked: String,
    pub unchecked: String,
    pub marker_style: StyleSpec,
    pub nest_indent: u8,
}

impl Default for Lists {
    fn default() -> Self {
        Self {
            style: StyleSpec::default(),
            size: BlockSize::default(),
            bullets: vec!["-".into()],
            ordered_suffix: ".".into(),
            checked: "[x]".into(),
            unchecked: "[ ]".into(),
            marker_style: StyleSpec::default(),
            nest_indent: 2,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct HorizontalRules {
    pub style: StyleSpec,
    pub size: BlockSize,
    pub character: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct Links {
    pub style: StyleSpec,
    pub destination_style: StyleSpec,
    pub show_destination: bool,
}

impl Default for Links {
    fn default() -> Self {
        Self {
            style: StyleSpec::default(),
            destination_style: StyleSpec::default(),
            show_destination: true,
        }
    }
}

impl Markdown {
    pub(super) fn validate(&self) -> Result<()> {
        for (name, style) in [
            ("body", &self.body),
            ("paragraphs.style", &self.paragraphs.style),
            ("headings.style", &self.headings.style),
            ("code_blocks.style", &self.code_blocks.style),
            (
                "code_blocks.language_style",
                &self.code_blocks.language_style,
            ),
            ("code_blocks.keyword_style", &self.code_blocks.keyword_style),
            (
                "code_blocks.line_number_style",
                &self.code_blocks.line_number_style,
            ),
            ("tables.style", &self.tables.style),
            ("tables.header_style", &self.tables.header_style),
            ("tables.border_style", &self.tables.border_style),
            ("block_quotes.style", &self.block_quotes.style),
            ("lists.style", &self.lists.style),
            ("lists.marker_style", &self.lists.marker_style),
            ("horizontal_rules.style", &self.horizontal_rules.style),
            ("links.style", &self.links.style),
            ("links.destination_style", &self.links.destination_style),
            ("inline_code", &self.inline_code),
            ("strong", &self.strong),
            ("emphasis", &self.emphasis),
            ("strikethrough", &self.strikethrough),
        ] {
            style.validate().with_context(|| name.to_owned())?;
        }
        for (name, size) in [
            ("paragraphs", self.paragraphs.size),
            ("headings", self.headings.size),
            ("code_blocks", self.code_blocks.size),
            ("tables", self.tables.size),
            ("block_quotes", self.block_quotes.size),
            ("lists", self.lists.size),
            ("horizontal_rules", self.horizontal_rules.size),
        ] {
            size.validate().with_context(|| name.to_owned())?;
        }
        for (level, formatting) in &self.headings.levels {
            formatting
                .style
                .validate()
                .and_then(|()| formatting.size.validate())
                .with_context(|| format!("headings.levels.{level:?}"))?;
        }
        self.block_quotes
            .marker
            .validate()
            .context("block_quotes.marker")?;
        ensure!(
            self.tables.column_padding <= 4,
            "tables.column_padding must be at most four columns"
        );
        ensure!(
            (1..=32).contains(&self.tables.min_column_width),
            "tables.min_column_width must be from 1 to 32"
        );
        ensure!(
            (1..=8).contains(&self.lists.bullets.len()),
            "lists.bullets must contain one to eight markers"
        );
        ensure!(
            self.lists.nest_indent <= 8,
            "lists.nest_indent must be at most eight columns"
        );
        for bullet in self.lists.bullets.iter().chain([
            &self.lists.ordered_suffix,
            &self.lists.checked,
            &self.lists.unchecked,
        ]) {
            validate_marker(bullet).context("lists marker")?;
        }
        ensure!(
            self.horizontal_rules.character.chars().count() <= 1,
            "horizontal_rules.character must be one character or empty"
        );
        validate_marker(&self.horizontal_rules.character).context("horizontal_rules.character")
    }
}
