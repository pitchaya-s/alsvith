use alsvith_local::config::presentation::BlockSize;
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};

use crate::tui::rendered::RenderedLine;

#[derive(Clone, Copy)]
pub(super) struct BlockGeometry {
    pub width: usize,
    indent: usize,
    spacing: usize,
}

impl BlockGeometry {
    pub(super) fn new(size: BlockSize, available: usize) -> Self {
        let available = available.max(1);
        let indent = usize::from(size.indent.unwrap_or(0)).min(available - 1);
        let width = (available - indent).min(size.columns.map_or(available, usize::from));
        Self {
            width,
            indent,
            spacing: size.line_spacing.map_or(0, usize::from),
        }
    }

    pub(super) fn decorate(self, rows: Vec<RenderedLine>, style: Style) -> Vec<RenderedLine> {
        let fill = style
            .bg
            .is_some_and(|background| background != Color::Reset);
        let mut output = Vec::with_capacity(rows.len());
        for (index, mut row) in rows.into_iter().enumerate() {
            if index != 0 && self.spacing != 0 {
                let blank = if fill {
                    " ".repeat(self.width + self.indent)
                } else {
                    String::new()
                };
                output.extend(std::iter::repeat_n(
                    Line::styled(blank, style).into(),
                    self.spacing,
                ));
            }
            row.line.style = style.patch(row.line.style);
            if fill && row.line.width() < self.width {
                row.line
                    .spans
                    .push(Span::raw(" ".repeat(self.width - row.line.width())));
            }
            if self.indent > 0 {
                row.prepend(Span::raw(" ".repeat(self.indent)));
            }
            output.push(row);
        }
        output
    }
}
