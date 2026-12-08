use alsvith_local::config::presentation::BlockSize;
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_width::UnicodeWidthStr;

use super::{Layout, wrap};
use crate::tui::{
    rendered::RenderedLine,
    view::{blocks::BlockGeometry, clipped},
};

impl Layout<'_> {
    pub(super) fn list_item(&mut self) {
        self.flush();
        let index = self.lists.len().saturating_sub(1);
        let settings = &self.settings.lists;
        let marker = match self.lists.last_mut() {
            Some(Some(next)) => {
                let marker = format!("{next}{}", settings.ordered_suffix);
                *next = next.saturating_add(1);
                marker
            }
            _ => settings.bullets[index.min(settings.bullets.len() - 1)].clone(),
        };
        self.set_prefix(&marker);
    }

    pub(super) fn set_prefix(&mut self, marker: &str) {
        let settings = &self.settings.lists;
        let nesting = self.lists.len().saturating_sub(1);
        let indent = (nesting * usize::from(settings.nest_indent)).min(self.width / 2);
        let spacer = if marker.is_empty() { "" } else { " " };
        self.prefix = Some(Span::styled(
            format!("{}{marker}{spacer}", " ".repeat(indent)),
            self.palette.style(&settings.marker_style),
        ));
    }

    pub(super) fn flush(&mut self) {
        if self.spans.is_empty() && self.prefix.is_none() {
            return;
        }
        let (size, style) = self.text_format();
        let width = self.geometry(size).width;
        let prefix = self.prefix.take().map(|prefix| {
            let text = clipped(prefix.content.as_ref(), width.saturating_sub(1));
            Span::styled(text, prefix.style)
        });
        let prefix_width = prefix.as_ref().map_or(0, Span::width);
        let mut rows = wrap::styled(&self.spans, width - prefix_width);
        self.spans.clear();
        if let Some(prefix) = prefix {
            let hanging = Span::raw(" ".repeat(prefix_width));
            for (index, row) in rows.iter_mut().enumerate() {
                row.prepend(if index == 0 {
                    prefix.clone()
                } else {
                    hanging.clone()
                });
            }
        }
        self.emit(rows, size, style);
    }

    fn text_format(&self) -> (BlockSize, Style) {
        if let Some(level) = self.heading {
            let settings = &self.settings.headings;
            let style = self.palette.style(&settings.style);
            settings
                .levels
                .get(&level)
                .map_or((settings.size, style), |format| {
                    (
                        settings.size.with(format.size),
                        style.patch(self.palette.style(&format.style)),
                    )
                })
        } else if !self.lists.is_empty() {
            (
                self.settings.lists.size,
                self.palette.style(&self.settings.lists.style),
            )
        } else {
            (
                self.settings.paragraphs.size,
                self.palette.style(&self.settings.paragraphs.style),
            )
        }
    }

    pub(super) fn rule(&mut self) {
        self.flush();
        let rule = &self.settings.horizontal_rules;
        let size = rule.character.as_str().width();
        if let Some(count) = self.geometry(rule.size).width.checked_div(size) {
            let line = Line::raw(rule.character.repeat(count));
            self.emit(
                vec![line.into()],
                rule.size,
                self.palette.style(&rule.style),
            );
        }
    }

    pub(super) fn geometry(&self, mut size: BlockSize) -> BlockGeometry {
        let mut available = self.width;
        if self.quote_depth > 0 {
            let quote = &self.settings.block_quotes;
            let (indent, markers) = self.quote_gutter();
            available -= indent + markers * quote.marker.text.as_str().width();
            if let Some(columns) = quote.size.columns {
                available = available.min(usize::from(columns));
            }
            size.line_spacing = size.line_spacing.or(quote.size.line_spacing);
        }
        BlockGeometry::new(size, available)
    }

    fn quote_gutter(&self) -> (usize, usize) {
        let settings = &self.settings.block_quotes;
        let space = self.width / 2;
        let indent = usize::from(settings.size.indent.unwrap_or(0)).min(space);
        let width = settings.marker.text.as_str().width();
        let markers = (space - indent)
            .checked_div(width)
            .map_or(0, |fit| self.quote_depth.min(fit));
        (indent, markers)
    }

    pub(super) fn emit(&mut self, rows: Vec<RenderedLine>, size: BlockSize, style: Style) {
        if rows.is_empty() {
            return;
        }
        self.separate(size.before);
        let mut base = self.palette.style(&self.settings.body);
        if self.quote_depth > 0 {
            base = base.patch(self.palette.style(&self.settings.block_quotes.style));
        }
        let mut rows = self.geometry(size).decorate(rows, base.patch(style));
        if self.quote_depth > 0 {
            let (indent, markers) = self.quote_gutter();
            let marker = &self.settings.block_quotes.marker;
            let rail = Span::styled(
                marker.text.repeat(markers),
                self.palette.style(&marker.style),
            );
            let padding = Span::raw(" ".repeat(indent));
            for row in &mut rows {
                if markers != 0 {
                    row.prepend(rail.clone());
                }
                if indent != 0 {
                    row.prepend(padding.clone());
                }
            }
        }
        self.lines.append(&mut rows);
        self.separate(size.after);
    }

    pub(super) fn separate(&mut self, count: Option<u8>) {
        let count = count.map_or(0, usize::from);
        let existing = self
            .lines
            .iter()
            .rev()
            .take(count)
            .take_while(|row| row.line.spans.is_empty())
            .count();
        self.lines.extend(std::iter::repeat_n(
            RenderedLine::default(),
            count - existing,
        ));
    }
}
