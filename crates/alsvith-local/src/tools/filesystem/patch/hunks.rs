use std::iter::Peekable;

use anyhow::{Context, Result, bail, ensure};

use crate::workspace::MAX_FILE_BYTES;

use super::syntax;

pub(super) struct Hunk<'a> {
    old: Range,
    new: Range,
    lines: Vec<Line<'a>>,
}

struct Range {
    offset: usize,
    count: usize,
}

struct Line<'a> {
    text: &'a str,
    newline: bool,
    kind: Kind,
}

#[derive(Clone, Copy)]
enum Kind {
    Context,
    Remove,
    Add,
}

impl Range {
    fn parse(field: &str, sign: char) -> Result<Self> {
        let field = field.strip_prefix(sign).context("invalid hunk range")?;
        let (line, count) = field.split_once(',').unwrap_or((field, "1"));
        let line: usize = line.parse().context("invalid hunk line number")?;
        let count: usize = count.parse().context("invalid hunk length")?;
        let offset = if count == 0 {
            line
        } else {
            line.checked_sub(1)
                .context("nonempty hunks start at line 1 or later")?
        };
        offset.checked_add(count).context("hunk range overflows")?;
        Ok(Self { offset, count })
    }
}

impl<'a> Hunk<'a> {
    pub(super) fn parse(
        heading: &str,
        input: &mut Peekable<impl Iterator<Item = &'a str>>,
    ) -> Result<Self> {
        let mut fields = heading.split_ascii_whitespace();
        ensure!(
            fields.next() == Some("@@"),
            "expected a unified hunk header"
        );
        let old = Range::parse(fields.next().context("missing old hunk range")?, '-')?;
        let new = Range::parse(fields.next().context("missing new hunk range")?, '+')?;
        ensure!(
            fields.next() == Some("@@"),
            "missing closing @@ in hunk header"
        );
        ensure!(old.count != 0 || new.count != 0, "empty hunk");
        let (mut read_old, mut read_new) = (0, 0);
        let mut lines = Vec::new();
        while read_old != old.count || read_new != new.count {
            let line = input.next().context("patch ended inside a hunk")?;
            let kind = match line.as_bytes().first() {
                Some(b' ') => Kind::Context,
                Some(b'-') => Kind::Remove,
                Some(b'+') => Kind::Add,
                _ => bail!("expected context, removed, or added line inside hunk"),
            };
            read_old += usize::from(!matches!(kind, Kind::Add));
            read_new += usize::from(!matches!(kind, Kind::Remove));
            ensure!(
                read_old <= old.count && read_new <= new.count,
                "hunk exceeds its stated range"
            );

            let newline = input
                .next_if(|line| syntax(line) == "\\ No newline at end of file")
                .is_none();
            lines.push(Line {
                text: &line[1..],
                newline,
                kind,
            });
        }
        Ok(Self { old, new, lines })
    }
}

pub(super) fn apply(original: &str, hunks: &[Hunk<'_>]) -> Result<String> {
    let mut input = original.split_inclusive('\n');
    let mut output = Output::default();
    let mut old_line = 0;
    for hunk in hunks {
        let untouched = hunk
            .old
            .offset
            .checked_sub(old_line)
            .context("hunks overlap or are out of order")?;
        for _ in 0..untouched {
            output.push_existing(
                input
                    .next()
                    .context("hunk starts past the end of the file")?,
            )?;
        }
        ensure!(
            output.lines == hunk.new.offset,
            "new hunk range disagrees with preceding lines"
        );
        old_line = hunk.old.offset;

        for line in &hunk.lines {
            if !matches!(line.kind, Kind::Add) {
                let existing = input
                    .next()
                    .context("hunk extends past the end of the file")?;
                old_line += 1;
                let (existing, newline) = split_newline(existing);
                ensure!(
                    existing == line.text && newline == line.newline,
                    "hunk does not match the current file at line {old_line}"
                );
            }
            if !matches!(line.kind, Kind::Remove) {
                output.push(line.text, line.newline)?;
            }
        }
    }
    for line in input {
        output.push_existing(line)?;
    }
    Ok(output.text)
}

#[derive(Default)]
struct Output {
    text: String,
    lines: usize,
    ended: bool,
}

impl Output {
    fn push_existing(&mut self, line: &str) -> Result<()> {
        let (text, newline) = split_newline(line);
        self.push(text, newline)
    }

    fn push(&mut self, text: &str, newline: bool) -> Result<()> {
        ensure!(!self.ended, "patch places text after an unterminated line");
        ensure!(
            self.text.len() + text.len() + usize::from(newline) <= MAX_FILE_BYTES,
            "patched file exceeds the workspace file limit"
        );
        self.text.push_str(text);
        if newline {
            self.text.push('\n');
        }
        self.lines += 1;
        self.ended = !newline;
        Ok(())
    }
}

fn split_newline(line: &str) -> (&str, bool) {
    line.strip_suffix('\n')
        .map_or((line, false), |text| (text, true))
}
