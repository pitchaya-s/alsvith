use std::{cell::RefCell, collections::VecDeque};

use crate::safe_text;
use alsvith_core::{Status, ToolResult};
use alsvith_local::tools::TodoList;

use super::rendered::RenderedLine;

type Cached = (usize, u64, Vec<RenderedLine>);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Role {
    User,
    Assistant,
    Notice,
}

pub(super) struct Entry {
    id: u64,
    pub sequence: Option<i64>,
    pub label: String,
    pub text: String,
    pub markdown: bool,
    pub role: Role,
    pub tool: Option<Tool>,
    pub reasoning: Option<Reasoning>,
    cache: RefCell<Option<Cached>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct EntryKey {
    id: u64,
    sequence: Option<i64>,
}

pub(super) struct Tool {
    pub source: Option<String>,
    pub status: Status,
    pub expanded: bool,
    /// The list a completed to-do update set, drawn in place of the result text.
    pub todo: Option<TodoList>,
}

pub(super) struct Reasoning {
    pub text: String,
    pub expanded: Option<bool>,
}

impl Entry {
    fn key(&self) -> EntryKey {
        EntryKey {
            id: self.id,
            sequence: self.sequence,
        }
    }

    pub(super) fn content(label: impl Into<String>, text: &str, markdown: bool) -> Self {
        let text = safe_text(text);
        Self {
            id: 0,
            sequence: None,
            label: label.into(),
            text: text[..text.floor_char_boundary(text.len().min(64 * 1024))].to_owned(),
            markdown,
            role: Role::Notice,
            tool: None,
            reasoning: None,
            cache: RefCell::new(None),
        }
    }

    pub(super) fn message(role: Role, text: &str) -> Self {
        let mut message = Self::content("", text, role == Role::Assistant);
        message.role = role;
        message
    }

    pub(super) fn assistant(text: &str, summary: &str) -> Self {
        let mut entry = Self::message(Role::Assistant, text);
        if !summary.trim().is_empty() {
            entry.reasoning = Some(Reasoning {
                text: safe_text(summary),
                expanded: None,
            });
        }
        entry
    }

    fn bytes(&self) -> usize {
        self.text.len()
            + self
                .reasoning
                .as_ref()
                .map_or(0, |summary| summary.text.len())
    }

    pub(super) fn tool(result: &ToolResult, expanded: bool) -> Self {
        let mut block = Self::content(result.name.clone(), &result.content, false);
        block.tool = Some(Tool {
            source: result.source.clone(),
            status: result.status,
            expanded,
            todo: TodoList::from_result(result),
        });
        block
    }

    pub(super) fn rendered(
        &self,
        width: usize,
        formatting: u64,
        render: impl FnOnce(&Self) -> Vec<RenderedLine>,
    ) -> Vec<RenderedLine> {
        let mut cache = self.cache.borrow_mut();
        if let Some((cached_width, cached_formatting, lines)) = &*cache
            && width == *cached_width
            && formatting == *cached_formatting
        {
            return lines.clone();
        }
        let lines = render(self);
        *cache = Some((width, formatting, lines.clone()));
        lines
    }
}

#[derive(Default)]
pub(super) struct Transcript {
    entries: VecDeque<Entry>,
    serial: u64,
    bytes: usize,
    anchor: Option<u64>,
    offset: usize,
}

impl Transcript {
    pub(super) fn entry(&self, key: EntryKey) -> Option<&Entry> {
        let first = self.entries.front()?.id;
        let index = usize::try_from(key.id.checked_sub(first)?).ok()?;
        self.entries.get(index).filter(|entry| entry.key() == key)
    }

    pub(super) fn push(&mut self, mut block: Entry) {
        self.serial += 1;
        block.id = self.serial;
        self.bytes += block.bytes();
        self.entries.push_back(block);
        while self.entries.len() > 2048 || self.bytes > 4 * 1024 * 1024 {
            let Some(removed) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= removed.bytes();
            if self.anchor == Some(removed.id) {
                self.anchor = self.entries.front().map(|entry| entry.id);
                self.offset = 0;
            }
        }
    }

    pub(super) fn last(&self) -> Option<&Entry> {
        self.entries.back()
    }

    pub(super) fn tail(&self) -> bool {
        self.anchor.is_none()
    }

    pub(super) fn follow(&mut self) {
        self.anchor = None;
        self.offset = 0;
    }

    pub(super) fn first(&mut self) {
        self.anchor = self.entries.front().map(|entry| entry.id);
        self.offset = 0;
    }

    pub(super) fn first_sequence(&self) -> Option<i64> {
        self.entries.iter().find_map(|entry| entry.sequence)
    }

    pub(super) fn last_sequence(&self) -> Option<i64> {
        self.entries.iter().rev().find_map(|entry| entry.sequence)
    }

    pub(super) fn select_sequence(&mut self, sequence: i64) {
        if let Some(entry) = self
            .entries
            .iter()
            .find(|entry| entry.sequence == Some(sequence))
        {
            self.anchor = Some(entry.id);
            self.offset = 0;
        }
    }

    pub(super) fn step(&mut self, direction: isize) -> bool {
        let current = self
            .anchor
            .or_else(|| self.entries.back().map(|entry| entry.id));
        if let Some(target) = current.and_then(|id| id.checked_add_signed(direction as i64))
            && self.entries.front().is_some_and(|entry| entry.id <= target)
            && self.entries.back().is_some_and(|entry| entry.id >= target)
        {
            self.anchor = Some(target);
            self.offset = 0;
            return true;
        }
        false
    }

    pub(super) fn select_latest(&mut self) {
        self.anchor = self
            .anchor
            .or_else(|| self.entries.back().map(|entry| entry.id));
    }

    pub(super) fn selected(&self) -> Option<&Entry> {
        let initial = self.entries.front()?.id;
        let chosen = self.anchor?;
        self.entries.get(chosen.saturating_sub(initial) as usize)
    }

    pub(super) fn toggle(&mut self, reasoning_expanded: bool) {
        let Some(initial) = self.entries.front().map(|entry| entry.id) else {
            return;
        };
        self.select_latest();
        if let Some(entry) = self
            .anchor
            .and_then(|id| self.entries.get_mut(id.saturating_sub(initial) as usize))
        {
            if let Some(tool) = &mut entry.tool {
                tool.expanded = !tool.expanded;
                *entry.cache.get_mut() = None;
            }
            if let Some(reasoning) = &mut entry.reasoning {
                reasoning.expanded = Some(!reasoning.expanded.unwrap_or(reasoning_expanded));
                *entry.cache.get_mut() = None;
            }
        }
        self.offset = 0;
    }

    pub(super) fn scroll(
        &mut self,
        rows: isize,
        height: usize,
        mut measure: impl FnMut(&Entry, Option<&Entry>) -> usize,
    ) {
        if rows == 0 || height == 0 {
            return;
        }
        let Some(mut index) = self.viewport_end() else {
            return;
        };
        let count = self.entries.len();
        let mut size =
            |index: usize| measure(&self.entries[index], self.entries.get(index + 1)).max(1);
        let current_rows = size(index);
        let mut offset = self.offset.min(current_rows - 1);
        if rows < 0 {
            let requested = rows.unsigned_abs();
            let mut available = current_rows - offset;
            for older in (0..index).rev() {
                if available >= height.saturating_add(requested) {
                    break;
                }
                available += size(older);
            }
            let distance = requested.min(available.saturating_sub(height));
            if distance == 0 {
                return;
            }
            offset += distance;
            let mut block = current_rows;
            while offset >= block {
                offset -= block;
                index -= 1;
                block = size(index);
            }
        } else {
            let mut distance = rows as usize;
            while distance > offset && index + 1 < count {
                distance -= offset + 1;
                index += 1;
                offset = size(index) - 1;
            }
            offset = offset.saturating_sub(distance);
            if index + 1 == count && offset == 0 {
                self.follow();
                return;
            }
        }
        self.anchor = Some(self.entries[index].id);
        self.offset = offset;
    }

    fn viewport_end(&self) -> Option<usize> {
        let first = self.entries.front()?.id;
        Some(
            self.anchor
                .map_or(self.entries.len() - 1, |id| (id - first) as usize),
        )
    }

    pub(super) fn visible(
        &self,
        height: usize,
        mut render: impl FnMut(&Entry, Option<&Entry>, bool) -> Vec<RenderedLine>,
    ) -> Vec<(EntryKey, RenderedLine)> {
        let Some(end) = self.viewport_end() else {
            return Vec::new();
        };
        let mut visible = VecDeque::with_capacity(height);
        for index in (0..=end).rev() {
            let entry = &self.entries[index];
            let selected = self.anchor == Some(entry.id);
            let mut lines = render(entry, self.entries.get(index + 1), selected);
            if selected && self.offset > 0 {
                let end = lines
                    .len()
                    .saturating_sub(self.offset.min(lines.len().saturating_sub(1)));
                lines.truncate(end);
            }
            for line in lines
                .into_iter()
                .rev()
                .take(height.saturating_sub(visible.len()))
            {
                visible.push_front((entry.key(), line));
            }
            if visible.len() >= height {
                break;
            }
        }
        visible.into()
    }
}

pub(super) fn status_name(status: Status) -> &'static str {
    match status {
        Status::Completed => "done",
        Status::Denied => "declined",
        Status::Invalid => "invalid",
        Status::Failed => "failed",
        Status::Uncertain => "uncertain",
    }
}
