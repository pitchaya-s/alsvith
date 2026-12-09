use std::{collections::VecDeque, ops::Range};

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const LIMIT: usize = 256 * 1024;

#[derive(Clone, Default)]
struct Revision {
    text: String,
    cursor: usize,
}

/// Pasted text that the draft shows as a placeholder until it is sent.
struct Paste {
    placeholder: String,
    text: String,
}

#[derive(Default)]
pub(super) struct Editor {
    value: Revision,
    undo: VecDeque<Revision>,
    redo: VecDeque<Revision>,
    history: Vec<String>,
    recall: Option<(usize, Revision)>,
    pastes: Vec<Paste>,
    pub normal: bool,
}

pub(super) struct Composition {
    pub rows: Vec<String>,
    pub cursor: (usize, usize),
}

impl Editor {
    pub(super) fn text(&self) -> &str {
        &self.value.text
    }

    /// Empties the draft and returns it with each placeholder replaced by its pasted text.
    pub(super) fn take(&mut self) -> String {
        let text = self.expanded();
        self.undo.clear();
        self.redo.clear();
        self.recall = None;
        self.pastes.clear();
        self.value = Revision::default();
        text
    }

    /// The draft with each placeholder still in it replaced by the text it stands for.
    pub(super) fn expanded(&self) -> String {
        let draft = &self.value.text;
        let mut found: Vec<_> = self
            .pastes
            .iter()
            .filter_map(|paste| draft.find(&paste.placeholder).map(|at| (at, paste)))
            .collect();
        found.sort_by_key(|(at, _)| *at);
        let mut text = String::with_capacity(draft.len());
        let mut done = 0;
        for (at, paste) in found {
            if at < done {
                continue;
            }
            text.push_str(&draft[done..at]);
            text.push_str(&paste.text);
            done = at + paste.placeholder.len();
        }
        text.push_str(&draft[done..]);
        text
    }

    /// Inserts pasted text, or a placeholder for it when it has more than `collapse_lines`
    /// lines. `template` names the placeholder with `{number}` and `{lines}`.
    pub(super) fn paste(&mut self, text: &str, collapse_lines: usize, template: &str) {
        let lines = text.lines().count();
        let room = LIMIT.saturating_sub(self.expanded().len());
        if collapse_lines == 0 || lines <= collapse_lines || text.len() > room {
            self.insert(text);
            return;
        }
        let number = self.pastes.len() + 1;
        let placeholder = template
            .replace("{number}", &number.to_string())
            .replace("{lines}", &lines.to_string());
        self.insert_block(placeholder, text.to_owned());
    }

    /// Inserts `placeholder`, which stands for `text` until the draft is sent. A placeholder
    /// that is already in the draft gets a number, so that each one stands for its own text.
    /// Text that does not fit in the draft is inserted as it is, where the draft's limit cuts
    /// it.
    pub(super) fn insert_block(&mut self, placeholder: String, text: String) {
        if text.len() > LIMIT.saturating_sub(self.expanded().len()) {
            self.insert(&text);
            return;
        }
        let taken = |candidate: &str| {
            self.value.text.contains(candidate)
                || self
                    .pastes
                    .iter()
                    .any(|paste| paste.placeholder == candidate)
        };
        let mut unique = placeholder.clone();
        let mut copy = 1;
        while taken(&unique) {
            copy += 1;
            unique = match placeholder.strip_suffix(']') {
                Some(open) => format!("{open} #{copy}]"),
                None => format!("{placeholder} #{copy}"),
            };
        }
        self.pastes.push(Paste {
            placeholder: unique.clone(),
            text,
        });
        self.insert(&unique);
    }

    pub(super) fn set(&mut self, text: String) {
        self.save();
        self.value = Revision {
            cursor: text.len(),
            text,
        };
    }

    pub(super) fn before_cursor(&self) -> &str {
        &self.value.text[..self.value.cursor]
    }

    pub(super) fn insert(&mut self, text: &str) {
        self.replace(self.value.cursor..self.value.cursor, text);
    }

    pub(super) fn replace(&mut self, range: Range<usize>, text: &str) {
        let room = LIMIT.saturating_sub(self.value.text.len() - range.len());
        let piece = &text[..text.floor_char_boundary(room.min(text.len()))];
        if range.is_empty() && piece.is_empty() {
            return;
        }
        let end = range.start + piece.len();
        self.save();
        self.value.text.replace_range(range, piece);
        // Inserting a combining character can merge the edit with its neighbor.
        self.value.cursor = boundary_at_or_after(&self.value.text, end);
    }

    pub(super) fn backspace(&mut self) {
        self.replace(
            previous(&self.value.text, self.value.cursor)..self.value.cursor,
            "",
        );
    }

    pub(super) fn delete(&mut self) {
        self.replace(
            self.value.cursor..next(&self.value.text, self.value.cursor),
            "",
        );
    }

    pub(super) fn delete_word_left(&mut self) {
        let end = self.value.cursor;
        self.word_left();
        self.replace(self.value.cursor..end, "");
    }

    /// Delete back through the text before the cursor to the white space before it, as a
    /// shell does. Punctuation such as the `@` of a file reference goes with its word.
    pub(super) fn delete_to_whitespace(&mut self) {
        let end = self.value.cursor;
        let text = self.value.text[..end].trim_end();
        let start = text
            .char_indices()
            .rfind(|(_, character)| character.is_whitespace())
            .map_or(0, |(at, character)| at + character.len_utf8());
        self.replace(start..end, "");
    }

    pub(super) fn delete_word_right(&mut self) {
        let start = self.value.cursor;
        self.word_right();
        self.replace(start..self.value.cursor, "");
    }

    /// Delete back to the start of the line, or the line break before it when already there.
    pub(super) fn delete_to_line_start(&mut self) {
        let end = self.value.cursor;
        self.home();
        if self.value.cursor == end {
            self.backspace();
        } else {
            self.replace(self.value.cursor..end, "");
        }
    }

    /// Delete to the end of the line, or the line break after it when already there.
    pub(super) fn delete_to_line_end(&mut self) {
        let start = self.value.cursor;
        self.end();
        if self.value.cursor == start {
            self.delete();
        } else {
            self.replace(start..self.value.cursor, "");
        }
    }

    pub(super) fn left(&mut self) {
        self.value.cursor = previous(&self.value.text, self.value.cursor);
    }
    pub(super) fn right(&mut self) {
        self.value.cursor = next(&self.value.text, self.value.cursor);
    }

    pub(super) fn word_left(&mut self) {
        let prefix = &self.value.text[..self.value.cursor];
        self.value.cursor = prefix
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(start, _)| start);
    }

    pub(super) fn word_right(&mut self) {
        let start = self.value.cursor;
        self.value.cursor = self.value.text[start..]
            .unicode_word_indices()
            .next()
            .map_or(self.value.text.len(), |(offset, word)| {
                start + offset + word.len()
            });
    }

    pub(super) fn home(&mut self) {
        self.value.cursor = self.value.text[..self.value.cursor]
            .rfind('\n')
            .map_or(0, |at| at + 1);
    }

    pub(super) fn end(&mut self) {
        self.value.cursor = self.value.text[self.value.cursor..]
            .find('\n')
            .map_or(self.value.text.len(), |at| self.value.cursor + at);
    }

    pub(super) fn vertical(&mut self, direction: isize, width: usize) -> bool {
        let (rows, (row, column)) = self.layout(width);
        let Some(target) = row
            .checked_add_signed(direction)
            .and_then(|index| rows.get(index))
        else {
            return false;
        };
        self.value.cursor = target
            .points
            .iter()
            .take_while(|(cell, _)| *cell <= column)
            .last()
            .map_or(target.start, |(_, byte)| *byte);
        true
    }

    pub(super) fn undo(&mut self) {
        if let Some(prior) = self.undo.pop_back() {
            push_revision(&mut self.redo, std::mem::replace(&mut self.value, prior));
        }
    }

    pub(super) fn redo(&mut self) {
        if let Some(next) = self.redo.pop_back() {
            push_revision(&mut self.undo, std::mem::replace(&mut self.value, next));
        }
    }

    fn save(&mut self) {
        self.redo.clear();
        push_revision(&mut self.undo, self.value.clone());
    }

    pub(super) fn remember(&mut self, value: &str) {
        if value.is_empty() || self.history.last().is_some_and(|last| last == value) {
            return;
        }
        self.history.push(value.to_owned());
        while self.history.len() > 100
            || self.history.iter().map(String::len).sum::<usize>() > 2 * 1024 * 1024
        {
            self.history.remove(0);
        }
    }

    pub(super) fn history(&self) -> impl Iterator<Item = &str> {
        self.history.iter().rev().map(String::as_str)
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear();
        self.recall = None;
    }

    pub(super) fn history_previous(&mut self) {
        let count = self.history.len();
        if count == 0 {
            return;
        }
        let (index, draft) = self
            .recall
            .take()
            .unwrap_or_else(|| (count, self.value.clone()));
        let index = index.saturating_sub(1);
        let text = self.history[index].clone();
        self.value = Revision {
            cursor: text.len(),
            text,
        };
        self.recall = Some((index, draft));
    }

    pub(super) fn history_next(&mut self) {
        let Some((index, draft)) = self.recall.take() else {
            return;
        };
        if let Some(text) = self.history.get(index + 1).cloned() {
            self.value = Revision {
                cursor: text.len(),
                text,
            };
            self.recall = Some((index + 1, draft));
        } else {
            self.value = draft;
        }
    }

    pub(super) fn completion_word(&self) -> Option<(Range<usize>, &str)> {
        let prefix = &self.value.text[..self.value.cursor];
        let start = prefix
            .char_indices()
            .rfind(|(_, character)| character.is_whitespace())
            .map_or(0, |(at, character)| at + character.len_utf8());
        let word = &prefix[start..];
        if word.starts_with('@') {
            Some((start..self.value.cursor, word))
        } else {
            None
        }
    }

    pub(super) fn slash_word(&self) -> Option<(Range<usize>, &str)> {
        let query = self.value.text[..self.value.cursor].strip_prefix('/')?;
        // MCP prompt commands add `:` between the server and the prompt, whose name may hold `.`.
        if query
            .bytes()
            .any(|byte| !byte.is_ascii_alphanumeric() && !b"-_:.".contains(&byte))
        {
            return None;
        }
        let end = self
            .value
            .text
            .find(char::is_whitespace)
            .unwrap_or(self.value.text.len());
        Some((0..end, query))
    }

    pub(super) fn composition(&self, width: usize, max_rows: usize) -> Composition {
        let (rows, (row, column)) = self.layout(width);
        let start = row.saturating_sub(max_rows.saturating_sub(1));
        let rows = rows
            .into_iter()
            .skip(start)
            .take(max_rows)
            .map(|row| row.text)
            .collect();
        Composition {
            rows,
            cursor: (row - start, column.min(width.saturating_sub(1))),
        }
    }

    fn layout(&self, width: usize) -> (Vec<Line>, (usize, usize)) {
        let width = width.max(1);
        let mut rows = Vec::new();
        let mut line = Line::new(0);
        let mut caret = (0, 0);
        for (byte, grapheme) in self.value.text.grapheme_indices(true) {
            let span = if grapheme == "\t" {
                4 - line.width % 4
            } else {
                grapheme.width()
            };
            if grapheme != "\n" && line.width > 0 && line.width + span > width {
                rows.push(std::mem::replace(&mut line, Line::new(byte)));
            }
            if byte == self.value.cursor {
                caret = (rows.len(), line.width);
            }
            if grapheme == "\n" {
                rows.push(std::mem::replace(&mut line, Line::new(byte + 1)));
                continue;
            }
            if grapheme == "\t" {
                line.text.push_str(&" ".repeat(span));
            } else {
                line.text.push_str(grapheme);
            }
            line.width += span;
            line.points.push((line.width, byte + grapheme.len()));
        }
        if self.value.cursor == self.value.text.len() {
            caret = (rows.len(), line.width);
        }
        rows.push(line);
        (rows, caret)
    }
}

struct Line {
    start: usize,
    text: String,
    width: usize,
    points: Vec<(usize, usize)>,
}

impl Line {
    fn new(start: usize) -> Self {
        Self {
            start,
            text: String::new(),
            width: 0,
            points: Vec::new(),
        }
    }
}

fn push_revision(list: &mut VecDeque<Revision>, revision: Revision) {
    list.push_back(revision);
    while list.len() > 64
        || list.iter().map(|entry| entry.text.len()).sum::<usize>() > 2 * 1024 * 1024
    {
        list.pop_front();
    }
}

fn previous(value: &str, at: usize) -> usize {
    value
        .grapheme_indices(true)
        .take_while(|(index, _)| *index < at)
        .last()
        .map_or(0, |(index, _)| index)
}

fn next(value: &str, at: usize) -> usize {
    value
        .grapheme_indices(true)
        .find(|(index, _)| *index > at)
        .map_or(value.len(), |(index, _)| index)
}

fn boundary_at_or_after(value: &str, at: usize) -> usize {
    value
        .grapheme_indices(true)
        .find(|(index, _)| *index >= at)
        .map_or(value.len(), |(index, _)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE: &str = "[Pasted text #{number} +{lines} lines]";

    #[test]
    fn a_long_paste_shows_as_a_placeholder_and_is_sent_in_full() {
        let mut edit = Editor::default();
        let long = "line\n".repeat(12);
        edit.insert("Compare ");
        edit.paste(&long, 10, TEMPLATE);
        edit.insert(" with ");
        edit.paste("short\npaste", 10, TEMPLATE);
        edit.insert(" and ");
        edit.paste(&"other\n".repeat(11), 10, TEMPLATE);
        assert_eq!(
            edit.text(),
            "Compare [Pasted text #1 +12 lines] with short\npaste and [Pasted text #2 +11 lines]"
        );
        let sent = edit.take();
        assert_eq!(
            sent,
            format!(
                "Compare {long} with short\npaste and {}",
                "other\n".repeat(11)
            )
        );
        assert_eq!(edit.text(), "");
        assert_eq!(edit.expanded(), "");
    }

    #[test]
    fn a_repeated_placeholder_gets_a_number_and_keeps_its_own_text() {
        let mut edit = Editor::default();
        edit.insert_block("[Output of make +1 lines]".into(), "first\n".into());
        edit.insert(" ");
        edit.insert_block("[Output of make +1 lines]".into(), "second\n".into());
        edit.insert(" ");
        edit.insert_block("<make>".into(), "third\n".into());
        edit.insert_block("<make>".into(), "fourth\n".into());
        assert_eq!(
            edit.text(),
            "[Output of make +1 lines] [Output of make +1 lines #2] <make><make> #2"
        );
        assert_eq!(edit.take(), "first\n second\n third\nfourth\n");
    }

    #[test]
    fn a_deleted_placeholder_drops_its_text_and_collapsing_can_be_turned_off() {
        let mut edit = Editor::default();
        edit.paste(&"x\n".repeat(20), 10, TEMPLATE);
        edit.delete_to_line_start();
        edit.insert("typed");
        assert_eq!(edit.take(), "typed");
        edit.paste(&"x\n".repeat(20), 0, TEMPLATE);
        assert_eq!(edit.text(), "x\n".repeat(20));
        edit.take();
        edit.paste("a\nb\nc", 2, "<{lines} lines>");
        assert_eq!(edit.text(), "<3 lines>");
        assert_eq!(edit.expanded(), "a\nb\nc");
    }

    #[test]
    fn edits_complete_graphemes_in_the_middle() {
        let mut edit = Editor::default();
        edit.insert("x👩🏽‍💻z");
        edit.left();
        edit.backspace();
        edit.insert("e\u{301}");
        assert_eq!(edit.text(), "xe\u{301}z");
        edit.undo();
        assert_eq!(edit.text(), "xz");
        edit.redo();
        assert_eq!(edit.text(), "xe\u{301}z");
    }

    #[test]
    fn deletes_words_and_line_parts_around_the_cursor() {
        let mut edit = Editor::default();
        edit.insert("first line\nalpha beta gamma @src/main  ");
        edit.delete_to_whitespace();
        assert_eq!(edit.text(), "first line\nalpha beta gamma ");
        edit.delete_word_left();
        assert_eq!(edit.text(), "first line\nalpha beta ");
        edit.word_left();
        edit.word_left();
        edit.delete_word_right();
        assert_eq!(edit.text(), "first line\n beta ");
        edit.end();
        edit.delete_to_line_start();
        assert_eq!(edit.text(), "first line\n");
        edit.delete_to_line_start();
        assert_eq!(edit.text(), "first line");
        edit.home();
        edit.word_right();
        edit.delete_to_line_end();
        assert_eq!(edit.text(), "first");
        edit.undo();
        assert_eq!(edit.text(), "first line");
        edit.insert("\nnext");
        edit.vertical(-1, 80);
        edit.end();
        edit.delete_to_line_end();
        assert_eq!(edit.text(), "first linenext");
    }

    #[test]
    fn history_round_trip_preserves_draft_and_wrapped_movement() {
        let mut edit = Editor::default();
        edit.remember("first");
        edit.insert("ab界\ncd");
        edit.history_previous();
        assert_eq!(edit.text(), "first");
        edit.history_next();
        assert!(edit.vertical(-1, 8));
        edit.insert("x");
        assert_eq!(edit.text(), "abx界\ncd");
    }
}
