use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
};

use super::{CommandShortcut, Palette};
use alsvith_local::config::presentation::Welcome;
use unicode_width::UnicodeWidthStr;

pub(super) fn shortcuts(
    commands: &[&str],
    area: Rect,
    settings: &Welcome,
    palette: Palette,
    compact: bool,
) -> (Vec<Line<'static>>, Vec<CommandShortcut>) {
    let width = area.width;
    let style = palette.style(&settings.command_style);
    if !compact
        && area.height >= 22
        && !commands.is_empty()
        && let Some(rows) = described(commands, width, settings, palette, style)
    {
        return rows;
    }
    const GAP: u16 = 3;
    let mut rows = Vec::new();
    let mut targets = Vec::new();
    let mut spans = Vec::new();
    let mut column = 0;
    for &name in commands {
        // Configuration allows only ASCII identifiers, so bytes match terminal cells.
        let cells = name.len() as u16 + 1;
        if cells > width {
            continue;
        }
        if column > 0 && column + GAP + cells > width {
            rows.push(Line::from(std::mem::take(&mut spans)));
            column = 0;
        }
        if column > 0 {
            spans.push(Span::raw("   "));
            column += GAP;
        }
        targets.push(CommandShortcut {
            area: Rect::new(column, rows.len() as u16, cells, 1),
            name: name.to_owned(),
        });
        spans.push(Span::styled(format!("/{name}"), style));
        column += cells;
    }
    if !spans.is_empty() {
        rows.push(Line::from(spans));
    }
    (rows, targets)
}

/// A two-column directory only when every enabled shortcut has a complete caption.
fn described(
    commands: &[&str],
    width: u16,
    settings: &Welcome,
    palette: Palette,
    style: Style,
) -> Option<(Vec<Line<'static>>, Vec<CommandShortcut>)> {
    let column_width = usize::from(width / 2);
    let label_width = commands.iter().map(|name| name.len() + 3).max()?;
    let mut targets = Vec::new();
    let mut rows = Vec::new();
    for pair in commands.chunks(2) {
        let mut line = Line::default();
        for (i, &name) in pair.iter().enumerate() {
            let description = settings.descriptions.get(name)?;
            let used = label_width + description.width();
            if description.is_empty() || used + 2 > column_width {
                return None;
            }
            let x = i * column_width;
            targets.push(CommandShortcut {
                area: Rect::new(x as u16, rows.len() as u16, used as u16, 1),
                name: name.into(),
            });
            line.spans.push(Span::raw(" ".repeat(x - line.width())));
            line.spans.push(Span::styled(format!("/{name}"), style));
            line.spans
                .push(Span::raw(" ".repeat(label_width - name.len() - 1)));
            line.spans
                .push(Span::styled(description.clone(), palette.quiet()));
        }
        rows.push(line);
    }
    Some((rows, targets))
}
