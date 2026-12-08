use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::safe_text;

pub(super) fn inline(text: &str) -> String {
    safe_text(text).replace(['\n', '\t'], " ")
}

pub(super) fn clipped(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let marker = if width >= 4 { "..." } else { "" };
    let room = width - marker.len();
    let mut used = 0;
    let mut result = String::new();
    for piece in text.graphemes(true) {
        used += piece.width();
        if used > room {
            break;
        }
        result.push_str(piece);
    }
    result.push_str(marker);
    result
}

pub(super) fn wrapped(text: &str, width: usize) -> Vec<Line<'static>> {
    text.split('\n')
        .flat_map(|line| textwrap::wrap(line, width.max(1)))
        .map(|part| Line::raw(part.into_owned()))
        .collect()
}

// Prewrap literal text in terminal cells without dropping spaces or splitting graphemes.
pub(super) fn literal_rows(line: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut column = 0;
    for piece in line.graphemes(true) {
        let cells = piece.width();
        if column > 0 && column + cells > width {
            rows.push(std::mem::take(&mut row));
            column = 0;
        }
        row.push_str(piece);
        column += cells;
    }
    rows.push(row);
    rows
}
