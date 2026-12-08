use std::{ops::Range, sync::Arc};

use unicode_width::UnicodeWidthStr;
use url::Url;

use crate::tui::rendered::{LinkRegion, RenderedLine};

pub(super) fn is_http(text: &str) -> bool {
    !text.contains(|ch: char| ch.is_whitespace() || ch.is_control())
        && Url::parse(text)
            .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

pub(super) fn bare_links(text: &str) -> Vec<(Range<usize>, Arc<str>)> {
    let mut links = Vec::new();
    let mut consumed = 0;
    for (colon, _) in text.match_indices("://") {
        if colon < consumed {
            continue;
        }
        let start = ["https", "http"].into_iter().find_map(|scheme| {
            let index = colon.checked_sub(scheme.len())?;
            text.get(index..colon)?
                .eq_ignore_ascii_case(scheme)
                .then_some(index)
        });
        let Some(start) = start else { continue };
        if text[..start]
            .chars()
            .next_back()
            .is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
        {
            continue;
        }
        let end = text[start..]
            .find(|ch: char| {
                ch.is_whitespace()
                    || ch.is_control()
                    || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '|')
            })
            .map_or(text.len(), |offset| start + offset);
        consumed = end;
        let url = trim_punctuation(&text[start..end]);
        if is_http(url) {
            links.push((start..start + url.len(), Arc::from(url)));
        }
    }
    links
}

pub(super) fn annotate(
    row: &mut RenderedLine,
    text: &str,
    visible: Range<usize>,
    links: &[(Range<usize>, Arc<str>)],
    first: &mut usize,
) {
    while links
        .get(*first)
        .is_some_and(|(range, _)| range.end <= visible.start)
    {
        *first += 1;
    }
    for (range, url) in links[*first..]
        .iter()
        .take_while(|(range, _)| range.start < visible.end)
    {
        let start = range.start.max(visible.start);
        let end = range.end.min(visible.end);
        let left = text[visible.start..start].width();
        let right = left + text[start..end].width();
        if left < right
            && !row
                .links
                .iter()
                .any(|link| link.columns.start < right && left < link.columns.end)
        {
            row.links.push(LinkRegion {
                columns: left..right,
                url: url.clone(),
            });
        }
    }
}

fn trim_punctuation(mut text: &str) -> &str {
    let balances = |open: char, close: char| {
        text.chars().fold(0isize, |balance, ch| {
            balance + isize::from(ch == close) - isize::from(ch == open)
        })
    };
    let mut pairs = [
        (')', balances('(', ')')),
        (']', balances('[', ']')),
        ('}', balances('{', '}')),
    ];
    while let Some(last) = text.chars().next_back() {
        if let Some((_, excess)) = pairs
            .iter_mut()
            .find(|(close, excess)| *close == last && *excess > 0)
        {
            *excess -= 1;
        } else if !matches!(last, '.' | ',' | ';' | ':' | '?' | '!') {
            break;
        }
        text = &text[..text.len() - last.len_utf8()];
    }
    text
}
