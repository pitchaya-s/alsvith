use std::{iter::Peekable, str::SplitTerminator};

use ratatui::{
    style::Style,
    text::{Line, Span},
};

use super::{Palette, clipped, format::literal_slices};
use crate::review_text;

const NO_NEWLINE: &str = "\\ No newline at end of file";

pub(super) struct EditDiff<'a> {
    files: Vec<FileDiff<'a>>,
    escape_literals: bool,
}

struct FileDiff<'a> {
    path: &'a str,
    operation: &'static str,
    old_mode: Option<&'a str>,
    new_mode: Option<&'a str>,
    added: usize,
    removed: usize,
    last_line: usize,
    lines: Vec<Change<'a>>,
}

enum Change<'a> {
    Text {
        number: usize,
        sign: char,
        text: &'a str,
    },
    NoNewline,
}

type Source<'a> = Peekable<SplitTerminator<'a, char>>;

impl<'a> EditDiff<'a> {
    /// Parse the unified preview emitted by a workspace edit. Other preview
    /// formats can be rendered verbatim by the caller.
    pub(super) fn parse(text: &'a str) -> Option<Self> {
        let mut source = text.split_terminator('\n').peekable();
        let mut files = Vec::new();
        while source.peek().is_some() {
            let before = source.next()?.strip_prefix("--- ")?;
            let after = source.next()?.strip_prefix("+++ ")?;
            let (path, operation) = match (before, after) {
                ("/dev/null", path) if path != "/dev/null" => (path, "Create"),
                (path, "/dev/null") if path != "/dev/null" => (path, "Delete"),
                (before, after) if before == after && before != "/dev/null" => (before, "Edit"),
                _ => return None,
            };
            if path.is_empty() || path.chars().any(char::is_control) {
                return None;
            }
            let mut file = FileDiff {
                path,
                operation,
                old_mode: None,
                new_mode: None,
                added: 0,
                removed: 0,
                last_line: 0,
                lines: Vec::new(),
            };
            while source.peek().is_some_and(|line| line.starts_with("@@ ")) {
                file.hunk(&mut source)?;
            }
            file.old_mode = mode(&mut source, "old mode ")?;
            file.new_mode = mode(&mut source, "new mode ")?;
            files.push(file);
        }
        (!files.is_empty()).then(|| Self {
            files,
            escape_literals: text.contains('\t') || review_text(text) != text,
        })
    }

    pub(super) fn rows(
        &self,
        width: usize,
        palette: Palette,
        include_paths: bool,
        limit: Option<u16>,
    ) -> Vec<Line<'static>> {
        let cap = limit.map_or(usize::MAX, |limit| usize::from(limit) + 1);
        let mut rows = Vec::new();
        if self.escape_literals && limit.is_none() {
            rows.extend(
                super::wrapped("Tabs, controls, and backslashes are escaped.", width)
                    .into_iter()
                    .map(|line| line.style(palette.quiet())),
            );
        }
        'files: for file in &self.files {
            let name = if include_paths || self.files.len() > 1 {
                format!("{} {}", file.operation, self.visible(file.path))
            } else {
                file.operation.to_owned()
            };
            let heading = file.summary(&name, palette);
            if heading.width() > width && (include_paths || self.files.len() > 1) {
                rows.extend(
                    literal_slices(&name, width)
                        .take(cap - rows.len())
                        .map(|part| Line::styled(part.to_owned(), palette.heading())),
                );
                if rows.len() == cap {
                    break;
                }
                rows.push(file.summary("", palette));
            } else {
                rows.push(heading);
            }
            let mut remaining = cap - rows.len();
            let digits = file.last_line.checked_ilog10().unwrap_or(0) as usize + 1;
            let gutter = if width >= digits + 9 { digits + 2 } else { 0 };
            let indentation = " ".repeat(gutter + 2);
            for line in &file.lines {
                if remaining == 0 {
                    break 'files;
                }
                match line {
                    Change::NoNewline => {
                        rows.push(Line::styled(
                            clipped("  No newline at end of file", width),
                            palette.quiet(),
                        ));
                    }
                    Change::Text { number, sign, text } => {
                        if limit.is_some() && *sign == ' ' {
                            continue;
                        }
                        let sign_style = match sign {
                            '+' => Style::new().fg(palette.success),
                            '-' => Style::new().fg(palette.danger),
                            _ => palette.quiet(),
                        };
                        let text_style = if palette.change_background(*sign).is_some() {
                            Style::new().fg(palette.panel_foreground)
                        } else {
                            sign_style
                        };
                        let text = self.visible(text);
                        for (i, part) in
                            literal_slices(&text, width.saturating_sub(gutter + 2).max(1))
                                .take(remaining)
                                .enumerate()
                        {
                            let mut spans = Vec::with_capacity(3);
                            if i == 0 {
                                if gutter != 0 {
                                    spans.push(Span::styled(
                                        format!(" {number:>digits$} "),
                                        palette.quiet(),
                                    ));
                                }
                                spans.push(Span::styled(format!("{sign} "), sign_style));
                            } else {
                                spans.push(Span::raw(indentation.clone()));
                            }
                            spans.push(Span::styled(part.to_owned(), text_style));
                            rows.push(palette.paint_change(Line::from(spans), width, *sign));
                        }
                    }
                }
                remaining = cap - rows.len();
            }
            if rows.len() == cap {
                break;
            }
        }
        if let Some(limit) = limit
            && rows.len() > usize::from(limit)
        {
            rows.pop();
            rows.push(Line::styled(
                clipped("  More changes · expand to view", width),
                palette.quiet(),
            ));
        }
        rows
    }

    fn visible(&self, text: &str) -> String {
        if self.escape_literals {
            review_text(&text.replace('\\', "\\\\")).replace('\t', "\\t")
        } else {
            text.to_owned()
        }
    }
}

impl<'a> FileDiff<'a> {
    fn hunk(&mut self, source: &mut Source<'a>) -> Option<()> {
        let (old, rest) = source.next()?.strip_prefix("@@ -")?.split_once(" +")?;
        let new = rest.strip_suffix(" @@")?;
        let (mut old, mut old_left) = range(old)?;
        let (mut new, mut new_left) = range(new)?;
        let mut last_was_text = false;
        while old_left != 0 || new_left != 0 || source.peek() == Some(&NO_NEWLINE) {
            let line = source.next()?;
            if line == NO_NEWLINE && last_was_text {
                self.lines.push(Change::NoNewline);
                last_was_text = false;
                continue;
            }
            let sign = line.chars().next()?;
            let number = match sign {
                '+' => {
                    self.added += 1;
                    advance(&mut new, &mut new_left)?
                }
                '-' => {
                    self.removed += 1;
                    advance(&mut old, &mut old_left)?
                }
                ' ' => {
                    advance(&mut old, &mut old_left)?;
                    advance(&mut new, &mut new_left)?
                }
                _ => return None,
            };
            self.last_line = self.last_line.max(number);
            self.lines.push(Change::Text {
                number,
                sign,
                text: &line[1..],
            });
            last_was_text = true;
        }
        Some(())
    }

    fn summary(&self, name: &str, palette: Palette) -> Line<'static> {
        let mut tags = Vec::new();
        if self.added > 0 {
            tags.push(Span::styled(
                format!("+{}", self.added),
                Style::new().fg(palette.success),
            ));
        }
        if self.removed > 0 {
            tags.push(Span::styled(
                format!("-{}", self.removed),
                Style::new().fg(palette.danger),
            ));
        }
        let mode = match (self.old_mode, self.new_mode) {
            (Some(old), Some(new)) => Some(format!("Mode {old} → {new}")),
            (Some(mode), None) | (None, Some(mode)) => Some(format!("Mode {mode}")),
            (None, None) => None,
        };
        if let Some(mode) = mode {
            tags.push(Span::styled(mode, palette.quiet()));
        }
        let mut spans = Vec::new();
        if !name.is_empty() {
            spans.push(Span::styled(name.to_owned(), palette.heading()));
        }
        for tag in tags {
            if !spans.is_empty() {
                spans.push(Span::raw("  "));
            }
            spans.push(tag);
        }
        Line::from(spans)
    }
}

fn range(text: &str) -> Option<(usize, usize)> {
    let (start, count) = text.split_once(',').unwrap_or((text, "1"));
    Some((start.parse().ok()?, count.parse().ok()?))
}

fn advance(line: &mut usize, left: &mut usize) -> Option<usize> {
    *left = left.checked_sub(1)?;
    let current = *line;
    *line = line.checked_add(1)?;
    Some(current)
}

fn mode<'a>(source: &mut Source<'a>, prefix: &str) -> Option<Option<&'a str>> {
    let Some(mode) = source.peek().and_then(|line| line.strip_prefix(prefix)) else {
        return Some(None);
    };
    let mode = mode.strip_prefix("10")?;
    if mode.len() != 4 || !mode.bytes().all(|digit| matches!(digit, b'0'..=b'7')) {
        return None;
    }
    source.next();
    Some(Some(mode))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_content_that_looks_like_a_file_header() {
        let diff = EditDiff::parse(
            "--- example.txt\n+++ example.txt\n@@ -1 +1 @@\n--- previous\n+++ current\n",
        )
        .unwrap();
        let rows: Vec<_> = diff
            .rows(42, Palette::default(), false, None)
            .into_iter()
            .map(|row| row.to_string())
            .collect();
        assert_eq!(
            rows,
            ["Edit  +1  -1", " 1 - -- previous", " 1 + ++ current"]
        );
    }

    #[test]
    fn distinguishes_escaped_tabs_from_literal_backslashes() {
        let diff =
            EditDiff::parse("--- file\n+++ file\n@@ -1 +1 @@\n-before\\ttext\n+after\ttext\n")
                .unwrap();
        let rows: Vec<_> = diff
            .rows(80, Palette::default(), false, None)
            .into_iter()
            .map(|row| row.to_string())
            .collect();
        assert!(rows.iter().any(|row| row.ends_with(r"before\\ttext")));
        assert!(rows.iter().any(|row| row.ends_with(r"after\ttext")));
    }
}
