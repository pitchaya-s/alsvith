use alsvith_local::config::presentation::CommandSuggestions;
use ratatui::{
    style::Style,
    text::{Line, Span},
};

use unicode_width::UnicodeWidthStr;

use super::{Palette, clipped, inline};
use crate::tui::suggestions::Suggestions;

pub(super) fn rows(
    menu: &Suggestions<'_>,
    settings: &CommandSuggestions,
    room: usize,
    width: usize,
    palette: Palette,
) -> Vec<Line<'static>> {
    if room == 0 || width == 0 {
        return Vec::new();
    }
    if menu.rows.is_empty() {
        return if settings.empty_text.is_empty() {
            Vec::new()
        } else {
            vec![Line::styled(
                clipped(&settings.empty_text, width),
                palette.quiet(),
            )]
        };
    }

    let total = menu.rows.len();
    let visible = total.min(usize::from(settings.max_rows.max(1))).min(room);
    let show_position = visible < total && room > 1;
    let visible = visible.min(room - usize::from(show_position));
    let start = menu.selected.saturating_sub(visible - 1);
    let window = &menu.rows[start..start + visible];
    // Rows without labels, such as paths, may use the whole width.
    let labelled = window.iter().any(|row| !row.label.is_empty());
    let name_width = window
        .iter()
        .map(|row| row.text.width())
        .max()
        .unwrap_or_default()
        .min(if labelled && width >= 30 {
            width / 2
        } else {
            width
        });
    let mut rows = Vec::with_capacity(visible + usize::from(show_position));
    for (index, row) in window.iter().enumerate() {
        let name = clipped(&inline(&row.text), name_width);
        let selected = start + index == menu.selected;
        let (title_style, detail_style) = if selected {
            (Style::default(), Style::default())
        } else {
            (palette.heading(), palette.quiet())
        };
        let padding = name_width - name.width() + 2;
        let mut spans = vec![Span::styled(name, title_style)];
        if labelled && width > name_width + 2 {
            spans.push(Span::raw(" ".repeat(padding)));
            spans.push(Span::styled(
                clipped(&inline(row.label), width - name_width - 2),
                detail_style,
            ));
        }
        let mut line = Line::from(spans);
        if selected {
            line.spans
                .push(Span::raw(" ".repeat(width.saturating_sub(line.width()))));
            line.style = palette.selection();
        }
        rows.push(line);
    }
    if show_position {
        let position = format!("{}/{total}", menu.selected + 1);
        rows.push(Line::styled(clipped(&position, width), palette.quiet()));
    }
    rows
}
