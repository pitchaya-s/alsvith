//! Keyboard handling and editable state for setup prompts.

use std::ops::Range;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use crate::setup::dialog::Choice;

const INPUT_LIMIT: usize = 256 * 1024;

pub(super) fn pressed(event: &Event, code: KeyCode) -> bool {
    matches!(event, Event::Key(key) if key.code == code
        && key.kind == KeyEventKind::Press && key.modifiers.is_empty())
}

pub(super) fn control(key: KeyEvent, letter: char) -> bool {
    key.kind == KeyEventKind::Press
        && key.modifiers.difference(KeyModifiers::SHIFT) == KeyModifiers::CONTROL
        && matches!(key.code, KeyCode::Char(ch) if ch.eq_ignore_ascii_case(&letter))
}

pub(super) fn cancelled(event: &Event) -> bool {
    pressed(event, KeyCode::Esc) || matches!(event, Event::Key(key) if control(*key, 'c'))
}

#[derive(Default)]
pub(super) struct Edit {
    value: String,
    cursor: usize,
}

impl Edit {
    pub(super) fn value(&self) -> &str {
        &self.value
    }

    pub(super) fn into_value(self) -> String {
        self.value
    }

    pub(super) fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Paste(paste) => {
                let line = paste.trim_matches(['\r', '\n']);
                if line.contains(['\r', '\n', '\t']) || crate::safe_text(line) != line {
                    return false;
                }
                self.replace(self.cursor..self.cursor, line)
            }
            Event::Key(key) if control(key, 'u') => self.replace(0..self.value.len(), ""),
            Event::Key(key) if control(key, 'a') => {
                self.cursor = 0;
                false
            }
            Event::Key(key) if control(key, 'e') => {
                self.cursor = self.value.len();
                false
            }
            Event::Key(key)
                if key.kind != KeyEventKind::Release
                    && key.modifiers.difference(KeyModifiers::SHIFT).is_empty() =>
            {
                match key.code {
                    KeyCode::Backspace => self.replace(self.previous()..self.cursor, ""),
                    KeyCode::Delete => self.replace(self.cursor..self.next(), ""),
                    KeyCode::Left => {
                        self.cursor = self.previous();
                        false
                    }
                    KeyCode::Right => {
                        self.cursor = self.next();
                        false
                    }
                    KeyCode::Home => {
                        self.cursor = 0;
                        false
                    }
                    KeyCode::End => {
                        self.cursor = self.value.len();
                        false
                    }
                    KeyCode::Char(ch) => {
                        let mut buffer = [0; 4];
                        let grapheme: &str = ch.encode_utf8(&mut buffer);
                        if !ch.is_control() && crate::safe_text(grapheme) == grapheme {
                            self.replace(self.cursor..self.cursor, grapheme)
                        } else {
                            false
                        }
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn previous(&self) -> usize {
        self.value[..self.cursor]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(start, _)| start)
    }

    fn next(&self) -> usize {
        self.cursor
            + self.value[self.cursor..]
                .graphemes(true)
                .next()
                .map_or(0, str::len)
    }

    fn replace(&mut self, range: Range<usize>, value: &str) -> bool {
        if self.value.len() - range.len() + value.len() > INPUT_LIMIT {
            return false;
        }
        if range.is_empty() && value.is_empty() {
            return false;
        }
        let end = range.start + value.len();
        self.value.replace_range(range, value);
        // An edit can join neighboring graphemes across the edit boundary.
        self.cursor = self
            .value
            .grapheme_indices(true)
            .find(|(index, _)| *index >= end)
            .map_or(self.value.len(), |(index, _)| index);
        true
    }

    pub(super) fn visible(&self, width: usize, secret: bool) -> (String, u16) {
        let cells = |piece: &str| if secret { 1 } else { piece.width() };
        let mut start = self.cursor;
        let mut column = 0;
        for piece in self.value[..self.cursor].graphemes(true).rev() {
            let span = cells(piece);
            if column + span >= width {
                break;
            }
            column += span;
            start -= piece.len();
        }
        let mut display = String::new();
        let mut used = 0;
        for piece in self.value[start..].graphemes(true) {
            used += cells(piece);
            if used > width {
                break;
            }
            if secret {
                display.push('•');
            } else {
                display.push_str(piece);
            }
        }
        (display, column as u16)
    }
}

pub(super) struct Picker<'a> {
    choices: &'a [Choice],
    initial: usize,
    matches: Vec<usize>,
    pub(super) selected: usize,
    pub(super) filter: Edit,
}

impl<'a> Picker<'a> {
    pub(super) fn new(choices: &'a [Choice], selected: usize) -> Self {
        let selected = selected.min(choices.len().saturating_sub(1));
        Self {
            choices,
            initial: selected,
            matches: (0..choices.len()).collect(),
            selected,
            filter: Edit::default(),
        }
    }

    pub(super) fn choice(&self, index: usize) -> Option<&Choice> {
        self.matches.get(index).map(|&index| &self.choices[index])
    }

    pub(super) fn len(&self) -> usize {
        self.matches.len()
    }

    pub(super) fn handle(&mut self, event: Event) -> Option<usize> {
        if pressed(&event, KeyCode::Enter) {
            return self.matches.get(self.selected).copied();
        }
        if let Event::Key(key) = event
            && key.kind != KeyEventKind::Release
            && key.modifiers.difference(KeyModifiers::SHIFT).is_empty()
        {
            match key.code {
                KeyCode::Up | KeyCode::BackTab => {
                    self.selected = self.selected.saturating_sub(1);
                    return None;
                }
                KeyCode::Down | KeyCode::Tab => {
                    self.selected = (self.selected + 1).min(self.len().saturating_sub(1));
                    return None;
                }
                _ => {}
            }
        }
        if self.filter.handle(event) {
            self.refilter();
        }
        None
    }

    fn refilter(&mut self) {
        let query = self.filter.value().trim().to_lowercase();
        if query.is_empty() {
            self.matches = (0..self.choices.len()).collect();
            self.selected = self.initial;
            return;
        }
        let mut matches: Vec<_> = self
            .choices
            .iter()
            .enumerate()
            .filter_map(|(index, choice)| {
                let rank = rank(&choice.label, &query)
                    .map(|rank| (false, rank))
                    .or_else(|| rank(&choice.detail, &query).map(|rank| (true, rank)))?;
                Some((rank, index))
            })
            .collect();
        matches.sort_by_key(|&(rank, index)| (rank, index));
        self.matches = matches.into_iter().map(|(_, index)| index).collect();
        self.selected = 0;
    }
}

fn rank(text: &str, query: &str) -> Option<(bool, usize)> {
    let text = text.to_lowercase();
    if let Some(index) = text.find(query) {
        return Some((false, index));
    }
    let mut text = text.chars();
    let mut distance = 0;
    for ch in query.chars().filter(|ch| !ch.is_whitespace()) {
        distance += text.position(|candidate| candidate == ch)?;
    }
    Some((true, distance))
}

#[derive(Default)]
pub(super) struct Scroll {
    pub(super) offset: usize,
    page: usize,
    limit: usize,
}

impl Scroll {
    pub(super) fn fit(&mut self, visible: usize, total: usize) {
        self.page = visible.max(1);
        self.limit = total.saturating_sub(self.page);
        self.offset = self.offset.min(self.limit);
    }

    pub(super) fn handle(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release || !key.modifiers.is_empty() {
            return;
        }
        self.offset = match key.code {
            KeyCode::Up => self.offset.saturating_sub(1),
            KeyCode::Down => (self.offset + 1).min(self.limit),
            KeyCode::PageUp => self.offset.saturating_sub(self.page),
            KeyCode::PageDown => (self.offset + self.page).min(self.limit),
            KeyCode::Home => 0,
            KeyCode::End => self.limit,
            _ => self.offset,
        };
    }
}
