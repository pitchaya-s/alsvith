use ratatui::{
    layout::Rect,
    style::Style,
    text::{Line, Span},
};

use super::CommandShortcut;

pub(super) fn shortcuts(
    commands: &[&str],
    width: u16,
    style: Style,
) -> (Vec<Line<'static>>, Vec<CommandShortcut>) {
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
