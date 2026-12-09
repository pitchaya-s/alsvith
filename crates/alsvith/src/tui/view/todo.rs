use alsvith_local::{
    config::presentation::TodoRows,
    tools::{TodoList, TodoStatus},
};
use ratatui::text::Span;
use unicode_width::UnicodeWidthStr;

use super::{Palette, clipped, markdown};
use crate::tui::rendered::RenderedLine;

/// Draws one row for each item, with the marker and style of its state. Wrapped text stays
/// clear of the marker column.
pub(super) fn render(
    list: &TodoList,
    width: usize,
    rows: &TodoRows,
    palette: Palette,
) -> Vec<RenderedLine> {
    let mut lines = Vec::new();
    for item in &list.items {
        let row = match item.status {
            TodoStatus::Pending => &rows.pending,
            TodoStatus::InProgress => &rows.in_progress,
            TodoStatus::Done => &rows.done,
        };
        let marker = clipped(&row.marker.text, width.saturating_sub(1));
        let indent = " ".repeat(marker.width());
        let style = palette.style(&row.style);
        let text = markdown::plain(&item.text, width.saturating_sub(marker.width()).max(1));
        for (index, mut line) in text.into_iter().enumerate() {
            line.line.style = style;
            line.prepend(if index == 0 {
                Span::styled(marker.clone(), palette.style(&row.marker.style))
            } else {
                Span::raw(indent.clone())
            });
            lines.push(line);
        }
    }
    lines
}
