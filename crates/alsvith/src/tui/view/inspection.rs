use std::collections::BTreeMap;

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
    format::{clipped, inline, literal_rows},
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
fn diff_style(line: &str, palette: Palette) -> Style {
    if line.starts_with("diff ")
        || line.starts_with("--- ")
        || line.starts_with("+++ ")
        || line.starts_with("@@")
    {
        Style::new().fg(palette.accent)
    } else if line.starts_with('+') {
        Style::new().fg(palette.success)
    } else if line.starts_with('-') {
        Style::new().fg(palette.warning)
    } else {
        Style::default()
    }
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
    let lines: Vec<_> = safe_text(detail.body)
        .split('\n')
        .flat_map(|line| {
            let style = if detail.diff {
                diff_style(line, palette)
            } else {
                Style::default()
            };
            literal_rows(&line.replace('\t', "    "), width)
                .into_iter()
                .map(move |row| Line::styled(row, style))
        })
        .collect();
    let height = usize::from(content.height);
    let limit = lines.len().saturating_sub(height);
    let scroll = detail.scroll.min(limit);
    let hints = [
        (limit > 0).then(|| scroll_hint(bindings)).flatten(),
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
    draw_lines(frame, content, scroll_lines(lines, scroll, height));
    draw_lines(
        frame,
        footer,
        vec![key_legend(&focus.footer(&hints), width, false, palette)],
    );
    scroll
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
    let keys = [-1, 1]
        .into_iter()
        .filter_map(|direction| {
            keys::key_in(bindings, |binding| {
                binding.action() == "view.scroll"
                    && binding.args().map_or(1, ActionArgs::step_delta).signum() == direction
            })
        })
        .collect::<Vec<_>>();
    (!keys.is_empty()).then(|| format!("{} scroll", keys.join("/")))
}
