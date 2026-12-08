use alsvith_local::config::presentation::ClipboardToast;
use ratatui::{
    Frame,
    layout::{Alignment, Rect},
    widgets::{Block, BorderType, Clear, Paragraph},
};
use unicode_width::UnicodeWidthStr;

use super::{Palette, clipped, inline};

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    settings: &ClipboardToast,
    palette: Palette,
) {
    let label = inline(&settings.text);
    let inset = if area.width >= 20 { 2 } else { 0 };
    let width = (label.width() + 4).min(usize::from(area.width - inset)) as u16;
    let bordered = width >= 6 && area.height >= 5;
    let height = if bordered { 3 } else { 1 };
    let area = Rect::new(
        area.right() - width - inset,
        area.y + u16::from(bordered),
        width,
        height,
    );
    let text_width = usize::from(width - 2 * u16::from(bordered));
    let style = palette.style(&settings.style);
    let mut toast = Paragraph::new(clipped(&label, text_width))
        .style(style)
        .alignment(Alignment::Center);
    if bordered {
        toast = toast.block(Block::bordered().border_type(BorderType::Rounded));
    }
    frame.render_widget(Clear, area);
    frame.render_widget(toast, area);
}
