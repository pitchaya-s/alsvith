use alsvith_local::config::presentation::Presentation;
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use crate::tui::rendered::RenderedLine;

use super::{Palette, blocks::BlockGeometry, clipped, inline, markdown};

pub(super) fn render(
    source: &str,
    width: usize,
    presentation: &Presentation,
    palette: Palette,
) -> Vec<RenderedLine> {
    let user = &presentation.user_message;
    let marker = clipped(&user.rail.text, width.saturating_sub(1));
    let geometry = BlockGeometry::new(user.size, width.saturating_sub(marker.width()));
    let label = inline(&presentation.labels.user);
    let mut rows = Vec::new();
    if !label.is_empty() {
        rows.push(
            Line::styled(
                clipped(&label, geometry.width),
                palette.style(&user.label_style),
            )
            .into(),
        );
    }
    if user.markdown {
        rows.extend(markdown::render(
            source,
            geometry.width,
            &presentation.markdown,
            palette,
        ));
    } else if !source.is_empty() {
        rows.extend(markdown::plain(source, geometry.width));
    }
    let mut rows = geometry.decorate(rows, palette.style(&user.style));
    if !marker.is_empty() {
        let rail = Span::styled(marker, palette.style(&user.rail.style));
        for line in &mut rows {
            line.prepend(rail.clone());
        }
    }
    if rows.is_empty() {
        return rows;
    }
    std::iter::repeat_n(
        RenderedLine::default(),
        usize::from(user.size.before.unwrap_or(0)),
    )
    .chain(rows)
    .chain(std::iter::repeat_n(
        RenderedLine::default(),
        usize::from(user.size.after.unwrap_or(0)),
    ))
    .collect()
}
