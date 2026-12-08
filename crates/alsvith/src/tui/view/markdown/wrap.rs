use ratatui::text::{Line, Span};

use crate::{
    safe_text,
    tui::rendered::{LinkedSpan, RenderedLine},
};

use super::{super::literal_rows, links};

/// Wrap with textwrap's cell-width calculation, then recover styles and links from the source spans.
pub(super) fn styled(spans: &[LinkedSpan], width: usize) -> Vec<RenderedLine> {
    let mut text = String::new();
    let positions = spans
        .iter()
        .map(|linked| {
            let start = text.len();
            let span = &linked.span;
            text.push_str(&span.content);
            (start, text.len(), linked)
        })
        .collect::<Vec<_>>();
    let mut offset = 0;
    let mut first_span = 0;
    let mut first_link = 0;
    let links = links::bare_links(&text);
    let options =
        textwrap::Options::new(width.max(1)).word_splitter(textwrap::WordSplitter::NoHyphenation);
    textwrap::wrap(&text, options)
        .into_iter()
        .map(|row| {
            if row.is_empty() {
                return RenderedLine::default();
            }
            let Some(relative) = text[offset..].find(row.as_ref()) else {
                return Line::raw(row.into_owned()).into();
            };
            let start = offset + relative;
            let end = start + row.len();
            offset = end;
            while positions
                .get(first_span)
                .is_some_and(|(_, right, _)| *right <= start)
            {
                first_span += 1;
            }
            let mut row = positions[first_span..]
                .iter()
                .take_while(|(left, _, _)| *left < end)
                .map(|(left, right, linked)| LinkedSpan {
                    span: Span::styled(
                        text[start.max(*left)..end.min(*right)].to_owned(),
                        linked.span.style,
                    ),
                    url: linked.url.clone(),
                })
                .collect();
            links::annotate(&mut row, &text, start..end, &links, &mut first_link);
            row
        })
        .collect()
}

pub(super) fn literal(source: &str, width: usize) -> Vec<RenderedLine> {
    let mut output = Vec::new();
    for source_line in source.split('\n') {
        let text = safe_text(source_line).replace('\t', "    ");
        let links = links::bare_links(&text);
        let mut first = 0;
        let mut start = 0;
        for piece in literal_rows(&text, width) {
            let end = start + piece.len();
            let mut row = Line::raw(piece).into();
            links::annotate(&mut row, &text, start..end, &links, &mut first);
            output.push(row);
            start = end;
        }
    }
    output
}
