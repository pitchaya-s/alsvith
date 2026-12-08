use std::{ops::Range, sync::Arc};

use ratatui::text::{Line, Span};

#[derive(Clone)]
pub(super) struct LinkedSpan {
    pub span: Span<'static>,
    pub url: Option<Arc<str>>,
}

impl From<Span<'static>> for LinkedSpan {
    fn from(span: Span<'static>) -> Self {
        Self { span, url: None }
    }
}

#[derive(Clone)]
pub(super) struct LinkRegion {
    pub columns: Range<usize>,
    pub url: Arc<str>,
}

#[derive(Clone, Default)]
pub(super) struct RenderedLine {
    pub line: Line<'static>,
    pub links: Vec<LinkRegion>,
}

impl RenderedLine {
    pub(super) fn prepend(&mut self, span: Span<'static>) {
        let width = span.width();
        for link in &mut self.links {
            link.columns.start += width;
            link.columns.end += width;
        }
        self.line.spans.insert(0, span);
    }

    pub(super) fn extend(&mut self, row: &Self) {
        if !row.links.is_empty() {
            let offset = self.line.width();
            self.links.extend(row.links.iter().map(|link| LinkRegion {
                columns: link.columns.start + offset..link.columns.end + offset,
                url: link.url.clone(),
            }));
        }
        self.line.spans.extend(row.line.spans.iter().cloned());
    }
}

impl From<Line<'static>> for RenderedLine {
    fn from(line: Line<'static>) -> Self {
        Self {
            line,
            links: Vec::new(),
        }
    }
}

impl FromIterator<LinkedSpan> for RenderedLine {
    fn from_iter<T: IntoIterator<Item = LinkedSpan>>(spans: T) -> Self {
        let mut row = Self::default();
        let mut start = 0;
        for LinkedSpan { span, url } in spans {
            let end = start + span.width();
            if let Some(url) = url.filter(|_| start < end) {
                row.links.push(LinkRegion {
                    columns: start..end,
                    url,
                });
            }
            row.line.spans.push(span);
            start = end;
        }
        row
    }
}
