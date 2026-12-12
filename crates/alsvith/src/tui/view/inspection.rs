use std::collections::{BTreeMap, VecDeque};

use alsvith_local::config::{ActionArgs, KeyBinding};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Style,
    text::Line,
    widgets::Clear,
};

use crate::{safe_text, tui::keys};

use super::{
    Palette, draw_lines,
    format::{clipped, inline, literal_slices},
    key_legend,
    panel::PanelFocus,
};

pub(super) struct Detail<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub scroll: usize,
    /// Color added and removed lines, and file and hunk headers.
    pub diff: bool,
}

/// The color of one line of a unified diff.
fn diff_style(line: &str, palette: Palette) -> (Style, char) {
    if line.starts_with("diff ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
        || line.starts_with("@@")
    {
        (Style::new().fg(palette.accent), ' ')
    } else if line.starts_with('+') {
        (Style::new().fg(palette.success), '+')
    } else if line.starts_with('-') {
        (Style::new().fg(palette.danger), '-')
    } else {
        (Style::default(), ' ')
    }
}

pub(super) fn preview_rows(
    line: &str,
    width: usize,
    diff_palette: Option<Palette>,
) -> impl Iterator<Item = Line<'static>> {
    let (style, sign) =
        diff_palette.map_or((Style::default(), ' '), |palette| diff_style(line, palette));
    literal_slices(line, width).map(move |part| {
        let row = Line::styled(part.to_owned(), style);
        if let Some(palette) = diff_palette {
            palette.paint_change(row, width, sign)
        } else {
            row
        }
    })
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    detail: Detail<'_>,
    bindings: &BTreeMap<String, KeyBinding>,
    focus: PanelFocus<'_>,
    palette: Palette,
) -> usize {
    if area.is_empty() {
        return detail.scroll;
    }
    frame.render_widget(Clear, area);
    let [header, content, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(u16::from(area.height >= 3)),
    ])
    .areas(area);
    let width = usize::from(area.width);
    let height = usize::from(content.height);
    let (lines, scroll, more) = detail_page(&detail, width, height, palette);
    let hints = [
        (more || scroll > 0)
            .then(|| scroll_hint(bindings))
            .flatten(),
        action_hint(bindings, "view.dismiss", "back"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" | ");
    draw_lines(
        frame,
        header,
        vec![Line::styled(
            clipped(&inline(detail.title), width),
            if focus.active {
                palette.heading()
            } else {
                palette.quiet()
            },
        )],
    );
    draw_lines(frame, content, lines);
    draw_lines(
        frame,
        footer,
        vec![key_legend(&focus.footer(&hints), width, false, palette)],
    );
    scroll
}

/// Keep a rolling page so scrolling past the end or resizing clamps to a full
/// final screen. Stop at the first unseen row even for a multi-megabyte diff.
fn detail_page(
    detail: &Detail<'_>,
    width: usize,
    height: usize,
    palette: Palette,
) -> (Vec<Line<'static>>, usize, bool) {
    if height == 0 {
        return (Vec::new(), detail.scroll, false);
    }
    let mut rows = VecDeque::with_capacity(height);
    let mut scroll = 0;
    for source in detail.body.split('\n') {
        let line = safe_text(source).replace('\t', "    ");
        for row in preview_rows(&line, width, detail.diff.then_some(palette)) {
            if rows.len() == height {
                if scroll == detail.scroll {
                    return (rows.into(), scroll, true);
                }
                rows.pop_front();
                scroll += 1;
            }
            rows.push_back(row);
        }
    }
    (rows.into(), scroll, false)
}

pub(super) fn scroll_lines(lines: Vec<Line<'_>>, scroll: usize, height: usize) -> Vec<Line<'_>> {
    lines.into_iter().skip(scroll).take(height).collect()
}

pub(super) fn action_hint(
    bindings: &BTreeMap<String, KeyBinding>,
    action: &str,
    label: &str,
) -> Option<String> {
    keys::key_in(bindings, |binding| binding.action() == action).map(|key| format!("{key} {label}"))
}

pub(super) fn scroll_hint(bindings: &BTreeMap<String, KeyBinding>) -> Option<String> {
    direction_hint(bindings, "view.scroll", "scroll")
}

pub(super) fn direction_hint(
    bindings: &BTreeMap<String, KeyBinding>,
    action: &str,
    label: &str,
) -> Option<String> {
    let keys = [-1, 1]
        .into_iter()
        .filter_map(|direction| {
            keys::key_in(bindings, |binding| {
                binding.action() == action
                    && binding.args().map_or(1, ActionArgs::step_delta).signum() == direction
            })
        })
        .collect::<Vec<_>>();
    (!keys.is_empty()).then(|| format!("{} {label}", keys.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detail_pages_wrap_graphemes_and_clamp_after_resize() {
        let mut detail = Detail {
            title: "",
            body: "a界b\n\nlast",
            scroll: 0,
            diff: false,
        };
        let (first, offset, more) = detail_page(&detail, 3, 2, Palette::default());
        assert!(more && offset == 0);
        assert_eq!(first[0].to_string(), "a界");
        assert_eq!(first[1].to_string(), "b");
        detail.scroll = usize::MAX;
        let (last, offset, more) = detail_page(&detail, 4, 2, Palette::default());
        assert!(!more && offset == 1);
        assert_eq!(last[0].to_string(), "");
        assert_eq!(last[1].to_string(), "last");
    }
}
