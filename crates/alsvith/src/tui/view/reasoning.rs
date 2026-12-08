use alsvith_local::config::presentation::Presentation;
use ratatui::text::Line;

use super::{Palette, clipped, markdown};
use crate::tui::rendered::RenderedLine;

pub(super) fn render(
    text: &str,
    width: usize,
    presentation: &Presentation,
    palette: Palette,
    expanded: bool,
) -> Vec<RenderedLine> {
    let settings = &presentation.reasoning;
    if !settings.enabled || text.trim().is_empty() {
        return Vec::new();
    }
    let style = palette.style(&settings.style);
    let marker = if expanded { "[-]" } else { "[+]" };
    let label = format!("{marker} {}", settings.label);
    let mut lines = vec![Line::styled(clipped(&label, width), style).into()];
    if expanded {
        lines.extend(
            markdown::render(text, width, &presentation.markdown, palette)
                .into_iter()
                .map(|mut line| {
                    line.line.style = style.patch(line.line.style);
                    line
                }),
        );
    }
    lines
}
