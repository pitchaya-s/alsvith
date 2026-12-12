use alsvith_local::config::PickerPlacement;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::{
    Overlay, Palette, centered, chrome, clipped, draw_lines, format::literal_slices, inline,
    key_legend, panel::PanelFocus,
};

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    overlay: &Overlay<'_>,
    focus: PanelFocus<'_>,
    palette: Palette,
) -> bool {
    let Overlay::Picker {
        title,
        query_label,
        empty_text,
        query,
        rows,
        selected,
        loading,
        notice,
        hint,
        name_share,
        placement,
        ..
    } = *overlay
    else {
        return false;
    };
    let popup = placement == PickerPlacement::Popup && area != frame.area();
    let mut area = if popup { area } else { centered(area, 86) };
    // Keep short menus and their controls together. Filtering never moves the search field.
    if area.height >= 18 && area.width >= 64 && focus.shortcut.is_none() && !popup {
        let margin = (area.height / 8).min(4);
        area.y += margin;
        area.height -= 2 * margin;
        if area.width >= 66 {
            area.height = area
                .height
                .min((rows.len().saturating_add(5)).clamp(9, usize::from(area.height)) as u16);
        }
    }
    let gutter = if area.width >= 16 { 2 } else { 0 };
    let right_padding = if popup { gutter } else { 0 };
    let width = usize::from(area.width - gutter - right_padding);
    let [heading, filter, status, body, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(u16::from(area.height >= 2)),
        Constraint::Length(u16::from(
            area.height >= 8 || (notice.is_some() && area.height >= 5),
        )),
        Constraint::Min(0),
        Constraint::Length(u16::from(area.height >= 4)),
    ])
    .areas(area);
    let inset = |area: Rect| {
        Rect::new(
            area.x + gutter,
            area.y,
            area.width - gutter - right_padding,
            area.height,
        )
    };
    let selected = (selected < rows.len() && !loading).then_some(selected);
    let title = inline(title);
    let position = selected.map_or_else(
        || rows.len().to_string(),
        |index| format!("{}/{}", index + 1, rows.len()),
    );
    let heading_style = if focus.active {
        palette.heading()
    } else {
        palette.quiet()
    };
    let mut header = vec![Span::styled(clipped(&title, width), heading_style)];
    if !loading && !rows.is_empty() && title.width() + position.len() + 3 <= width {
        header.extend([
            Span::raw(" ".repeat(width - title.width() - position.len())),
            Span::styled(position, palette.quiet()),
        ]);
    }
    draw_lines(frame, inset(heading), vec![Line::from(header)]);

    let before = inline(query.before_cursor());
    let query = inline(query.text());
    let label = if width >= 12 {
        format!("{query_label}: ")
    } else {
        "? ".into()
    };
    let label_width = label.width();
    let room = width.saturating_sub(label_width + 1);
    let mut start = 0;
    if before.width() > room {
        let mut used = 0;
        start = before.len();
        for (i, piece) in before.grapheme_indices(true).rev() {
            used += piece.width();
            if used > room {
                break;
            }
            start = i;
        }
    }
    let filter = inset(filter);
    if !filter.is_empty() {
        if popup && palette.has_composer_surface() && palette.has_panel_surface() {
            frame.buffer_mut().set_style(filter, palette.composer());
        }
        let cursor = (label_width + before[start..].width()).min(width - 1) as u16;
        let displayed = literal_slices(&query[start..], width.saturating_sub(label_width))
            .next()
            .unwrap_or_default();
        if focus.active {
            frame.set_cursor_position((filter.x + cursor, filter.y));
        }
        draw_lines(
            frame,
            filter,
            vec![Line::from(vec![
                Span::styled(label, palette.quiet()),
                Span::raw(displayed.to_owned()),
            ])],
        );
    }

    let height = usize::from(body.height);
    let body = if popup { inset(body) } else { body };
    let row_width = usize::from(body.width);
    let padding = " ".repeat(if popup { 0 } else { usize::from(gutter) });
    let mut lines = Vec::new();
    if loading {
        lines.push(Line::styled(
            format!("{padding}Loading results..."),
            palette.quiet(),
        ));
    } else if rows.is_empty() {
        lines.push(Line::styled(
            clipped(&format!("{padding}{empty_text}"), row_width),
            palette.quiet(),
        ));
    }
    let capacity = height.saturating_sub(lines.len());
    let mut painted_selection = false;
    if capacity > 0 && !rows.is_empty() {
        let columns = width >= 64;
        // Names take the room they need, up to their share of the row. The detail has the rest.
        let primary_width = if columns {
            let widest = rows.iter().map(|row| row.primary.width()).max();
            (widest.unwrap_or(0) + 2).min(row_width * usize::from(name_share) / 100)
        } else {
            row_width
        };
        let row_height =
            |index: usize| 1 + usize::from(!columns && !rows[index].detail.trim().is_empty());
        let anchor = selected.unwrap_or(0);
        let mut start = anchor;
        let mut room = capacity.saturating_sub(row_height(anchor));
        if anchor + 1 < rows.len() && room > row_height(anchor + 1) {
            room -= row_height(anchor + 1);
        }
        while start > 0 && row_height(start - 1) <= room {
            start -= 1;
            room -= row_height(start);
        }
        for (index, row) in rows.iter().enumerate().skip(start) {
            if lines.len() >= height {
                break;
            }
            let focused = Some(index) == selected;
            let active = focus.active && focused;
            painted_selection |= active && row_width > usize::from(gutter) + 2;
            let marker = if focused { "> " } else { "  " };
            let title_style = if focused {
                Style::new().add_modifier(Modifier::BOLD)
            } else {
                Style::new()
            };
            let detail = inline(&row.detail);
            let label = clipped(&format!("{marker}{}", inline(&row.primary)), primary_width);
            let used = label.width();
            let mut spans = vec![Span::styled(label, title_style)];
            if columns && !detail.trim().is_empty() {
                spans.extend([
                    Span::raw(" ".repeat(primary_width + 3 - used)),
                    Span::styled(
                        clipped(&detail, row_width - primary_width - 3),
                        if active {
                            Style::default()
                        } else {
                            palette.quiet()
                        },
                    ),
                ]);
            }
            let mut line = Line::from(spans);
            if active {
                line.spans.push(Span::raw(
                    " ".repeat(row_width.saturating_sub(line.width())),
                ));
                line.style = palette.selection();
            }
            lines.push(line);
            if row_height(index) > 1 && lines.len() < height {
                let mut detail = clipped(&format!("  {detail}"), row_width);
                let style = if active {
                    detail.push_str(&" ".repeat(row_width.saturating_sub(detail.width())));
                    palette.selection()
                } else {
                    palette.quiet()
                };
                lines.push(Line::styled(detail, style));
            }
        }
    }
    draw_lines(frame, body, lines);
    if let Some(notice) = notice {
        let area = if status.is_empty() { footer } else { status };
        draw_lines(
            frame,
            inset(area),
            vec![Line::styled(clipped(notice, width), palette.alert())],
        );
        if status.is_empty() {
            return painted_selection;
        }
    }
    let hint = chrome(hint);
    draw_lines(
        frame,
        inset(footer),
        vec![key_legend(&focus.footer(&hint), width, false, palette)],
    );
    painted_selection
}
