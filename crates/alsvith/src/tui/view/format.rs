use ratatui::text::Line;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::safe_text;

pub(super) fn inline(text: &str) -> String {
    safe_text(text).replace(['\n', '\t'], " ")
}

pub(in crate::tui) fn clipped(text: &str, width: usize) -> String {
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

pub(super) fn disclosure(
    presentation: &alsvith_local::config::presentation::Presentation,
    expanded: bool,
    label: &str,
) -> String {
    let marker = if expanded {
        &presentation.expanded_marker
    } else {
        &presentation.collapsed_marker
    };
    if marker.is_empty() {
        label.to_owned()
    } else {
        format!("{marker} {label}")
    }
}

pub(super) fn wrapped(text: &str, width: usize) -> Vec<Line<'static>> {
    text.split('\n')
        .flat_map(|line| textwrap::wrap(line, width.max(1)))
        .map(|part| Line::raw(part.into_owned()))
        .collect()
}

// Prewrap literal text in terminal cells without dropping spaces or splitting graphemes.
pub(in crate::tui) fn literal_rows(line: &str, width: usize) -> Vec<String> {
    literal_slices(line, width).map(str::to_owned).collect()
}

/// Iterate without materializing the hidden part of a long line.
pub(super) fn literal_slices(line: &str, width: usize) -> impl Iterator<Item = &str> {
    let mut pieces = line.grapheme_indices(true).peekable();
    let mut start = Some(0);
    std::iter::from_fn(move || {
        let left = start.take()?;
        let mut column = 0;
        while let Some(&(index, piece)) = pieces.peek() {
            let cells = piece.width();
            if column > 0 && column + cells > width {
                start = Some(index);
                return Some(&line[left..index]);
            }
            column += cells;
            pieces.next();
        }
        Some(&line[left..])
    })
}
