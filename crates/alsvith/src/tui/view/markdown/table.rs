use alsvith_local::config::presentation::{TableBorder, TableLayout, Tables};
use pulldown_cmark::Alignment;
use ratatui::{
    style::Style,
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::tui::rendered::{LinkedSpan, RenderedLine};

use super::{Palette, wrap};

type Cell = Vec<LinkedSpan>;

pub(super) struct Table {
    alignments: Vec<Alignment>,
    rows: Vec<Vec<Cell>>,
    current: Vec<Cell>,
}

impl Table {
    pub(super) fn new(alignments: Vec<Alignment>) -> Self {
        Self {
            alignments,
            rows: Vec::new(),
            current: Vec::new(),
        }
    }

    pub(super) fn cell(&mut self, spans: Cell) {
        self.current.push(spans);
    }

    pub(super) fn row(&mut self) {
        if !self.current.is_empty() {
            self.rows.push(std::mem::take(&mut self.current));
        }
    }

    pub(super) fn render(
        self,
        width: usize,
        settings: &Tables,
        palette: Palette,
    ) -> Vec<RenderedLine> {
        let columns = self.alignments.len();
        if columns == 0 || self.rows.is_empty() {
            return Vec::new();
        }
        let heading = palette.style(&settings.header_style);
        let border = palette.style(&settings.border_style);
        let framed = settings.border == TableBorder::Rounded;
        let padding = usize::from(settings.column_padding);
        let minimum_column = usize::from(settings.min_column_width);
        let borders = (columns - 1) * (padding * 2 + 1) + usize::from(framed) * 2 * (padding + 1);
        let mut desired = vec![1; columns];
        let mut widest_glyph = vec![1; columns];
        for row in &self.rows {
            for ((column, glyph), spans) in desired.iter_mut().zip(&mut widest_glyph).zip(row) {
                let (natural_width, glyph_width) = cell_width(spans);
                *column = (*column).max(natural_width);
                *glyph = (*glyph).max(glyph_width);
            }
        }
        let mut widths: Vec<_> = desired
            .iter()
            .zip(widest_glyph)
            .map(|(&width, glyph)| width.min(minimum_column).max(glyph))
            .collect();
        let minimum = borders + widths.iter().sum::<usize>();
        if minimum > width || settings.layout == TableLayout::Stacked {
            return stacked(&self.rows, width, heading);
        }
        let mut remaining = width - minimum;
        while remaining > 0 {
            let mut grew = false;
            for (column, goal) in widths.iter_mut().zip(&desired) {
                if *column < *goal && remaining > 0 {
                    *column += 1;
                    remaining -= 1;
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
        let spacer = " ".repeat(padding);
        let column_divider = if framed { '│' } else { '|' };
        let column_border = Span::styled(format!("{spacer}{column_divider}{spacer}"), border);
        let left_border = Span::styled(format!("│{spacer}"), border);
        let right_border = Span::styled(format!("{spacer}│"), border);
        let mut lines = Vec::new();
        if framed {
            lines.push(frame_rule(&widths, padding, ['╭', '┬', '╮'], border));
        }
        for (index, row) in self.rows.iter().enumerate() {
            let rendered = widths
                .iter()
                .enumerate()
                .map(|(index, &width)| {
                    row.get(index)
                        .map_or_else(Vec::new, |spans| wrap::styled(spans, width))
                })
                .collect::<Vec<_>>();
            let height = rendered.iter().map(Vec::len).max().unwrap_or(0).max(1);
            for offset in 0..height {
                let mut line = RenderedLine::default();
                if index == 0 {
                    line.line.style = heading;
                }
                if framed {
                    line.line.spans.push(left_border.clone());
                }
                for (column, (&size, cell)) in widths.iter().zip(&rendered).enumerate() {
                    if column > 0 {
                        line.line.spans.push(column_border.clone());
                    }
                    let layout = cell.get(offset);
                    let space = size.saturating_sub(layout.map_or(0, |row| row.line.width()));
                    let left = match self.alignments[column] {
                        Alignment::Right => space,
                        Alignment::Center => space / 2,
                        _ => 0,
                    };
                    if left > 0 {
                        line.line.spans.push(Span::raw(" ".repeat(left)));
                    }
                    if let Some(layout) = layout {
                        line.extend(layout);
                    }
                    if space > left && (framed || column + 1 < columns) {
                        line.line.spans.push(Span::raw(" ".repeat(space - left)));
                    }
                }
                if framed {
                    line.line.spans.push(right_border.clone());
                }
                lines.push(line);
            }
            if index == 0 && settings.header_rule && (!framed || self.rows.len() > 1) {
                let rule = if framed {
                    frame_rule(&widths, padding, ['├', '┼', '┤'], border)
                } else {
                    let division = "-".repeat(padding);
                    let separator = widths
                        .iter()
                        .map(|&width| "-".repeat(width))
                        .collect::<Vec<_>>()
                        .join(&format!("{division}+{division}"));
                    Line::styled(separator, border).into()
                };
                lines.push(rule);
            }
        }
        if framed {
            lines.push(frame_rule(&widths, padding, ['╰', '┴', '╯'], border));
        }
        lines
    }
}

fn frame_rule(
    widths: &[usize],
    padding: usize,
    [left, joint, right]: [char; 3],
    style: Style,
) -> RenderedLine {
    let mut rule = String::new();
    rule.push(left);
    for (column, width) in widths.iter().enumerate() {
        if column != 0 {
            rule.push(joint);
        }
        rule.extend(std::iter::repeat_n('─', width + 2 * padding));
    }
    rule.push(right);
    Line::styled(rule, style).into()
}

fn cell_width(spans: &[LinkedSpan]) -> (usize, usize) {
    let mut widest = 0;
    let mut current = 0;
    let mut glyph_width = 0;
    for span in spans {
        let mut pieces = span.span.content.split('\n');
        current += pieces.next().unwrap_or_default().width();
        for part in pieces {
            widest = widest.max(current);
            current = part.width();
        }
        if !span.span.content.is_ascii() {
            for glyph in span.span.content.graphemes(true) {
                glyph_width = glyph_width.max(glyph.width());
            }
        }
    }
    (widest.max(current), glyph_width)
}

fn stacked(rows: &[Vec<Cell>], width: usize, heading: Style) -> Vec<RenderedLine> {
    let (headers, records) = rows.split_first().expect("a rendered table has a header");
    if records.is_empty() {
        return headers
            .iter()
            .flat_map(|cell| wrap::styled(cell, width))
            .collect();
    }
    let mut lines = Vec::new();
    for (index, record) in records.iter().enumerate() {
        if index > 0 {
            lines.push(RenderedLine::default());
        }
        for (column, cell) in record.iter().enumerate() {
            let mut spans = headers.get(column).cloned().unwrap_or_default();
            if !spans.is_empty() {
                for span in &mut spans {
                    span.span.style = heading.patch(span.span.style);
                }
                spans.push(Span::raw(" · ").into());
            }
            spans.extend(cell.iter().cloned());
            lines.extend(wrap::styled(&spans, width));
        }
    }
    lines
}
