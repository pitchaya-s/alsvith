use std::borrow::Cow;

#[derive(Clone, Copy)]
struct Fence<'a> {
    start: usize,
    line_end: usize,
    marker: u8,
    width: usize,
    info: &'a str,
}

impl<'a> Fence<'a> {
    fn read(offset: usize, line: &'a str) -> Option<Self> {
        let content = line.trim_start_matches(' ');
        let indent = line.len() - content.len();
        let marker = *content.as_bytes().first()?;
        if indent > 3 || !matches!(marker, b'`' | b'~') {
            return None;
        }
        let width = content.bytes().take_while(|&byte| byte == marker).count();
        let info = content[width..].trim();
        if width < 3 || (marker == b'`' && info.contains('`')) {
            return None;
        }
        Some(Self {
            start: offset + indent,
            line_end: offset + line.len(),
            marker,
            width,
            info,
        })
    }

    fn closes(self, opener: Self) -> bool {
        self.info.is_empty() && self.marker == opener.marker && self.width >= opener.width
    }
}

pub(super) fn is_markdown(language: &str) -> bool {
    language.eq_ignore_ascii_case("markdown") || language.eq_ignore_ascii_case("md")
}

/// Give Markdown examples their intended boundary when a named inner code fence
/// and the surrounding Markdown fence close on adjacent lines with equal markers.
/// The original transcript and clipboard text keep the source exactly as received.
pub(super) fn repair(source: &str) -> Cow<'_, str> {
    if !source.contains("```") && !source.contains("~~~") {
        return Cow::Borrowed(source);
    }
    let mut offset = 0;
    let candidates: Vec<_> = source
        .split_inclusive('\n')
        .filter_map(|line| {
            let candidate = Fence::read(offset, line);
            offset += line.len();
            candidate
        })
        .collect();
    let mut edits = Vec::new();
    let mut index = 0;
    while let Some(&outer) = candidates.get(index) {
        let remaining = &candidates[index + 1..];
        let Some(close) = remaining.iter().position(|fence| fence.closes(outer)) else {
            break;
        };
        index += close + 2;
        if !outer
            .info
            .split_whitespace()
            .next()
            .is_some_and(is_markdown)
        {
            continue;
        }
        let first_close = remaining[close];
        let Some(&next) = remaining.get(close + 1) else {
            continue;
        };
        if !next.closes(outer)
            || !source[first_close.line_end..next.start].trim().is_empty()
            || !close_matches_inner(&remaining[..close], first_close)
        {
            continue;
        }
        let width = next.width.max(first_close.width + 1);
        edits.push((outer, width));
        edits.push((next, width));
        index += 1;
    }
    if edits.is_empty() {
        return Cow::Borrowed(source);
    }
    let mut repaired = String::with_capacity(source.len());
    let mut previous = 0;
    for (fence, width) in edits {
        repaired.push_str(&source[previous..fence.start]);
        repaired.extend(std::iter::repeat_n(char::from(fence.marker), width));
        previous = fence.start + fence.width;
    }
    repaired.push_str(&source[previous..]);
    Cow::Owned(repaired)
}

fn close_matches_inner(fences: &[Fence<'_>], closer: Fence<'_>) -> bool {
    let mut inner = None;
    for &fence in fences {
        match inner {
            Some(opener) if fence.closes(opener) => inner = None,
            Some(_) => {}
            None => inner = Some(fence),
        }
    }
    inner.is_some_and(|opener| !opener.info.is_empty() && closer.closes(opener))
}
