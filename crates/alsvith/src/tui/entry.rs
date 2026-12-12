use std::{
    cell::RefCell,
    collections::{BTreeMap, VecDeque},
    sync::Arc,
};

use crate::safe_text;
use alsvith_core::{Effect, EventBody, Status, ToolResult};
use alsvith_local::tools::TodoList;
use uuid::Uuid;

use super::rendered::RenderedLine;

type Cached = (usize, u64, Arc<[RenderedLine]>);

#[derive(Default)]
struct RenderCache(RefCell<Option<Cached>>);

impl RenderCache {
    fn rows(
        &self,
        width: usize,
        formatting: u64,
        render: impl FnOnce() -> Vec<RenderedLine>,
    ) -> Arc<[RenderedLine]> {
        let mut cache = self.0.borrow_mut();
        if let Some((cached_width, cached_formatting, lines)) = &*cache
            && width == *cached_width
            && formatting == *cached_formatting
        {
            return lines.clone();
        }
        let lines: Arc<[_]> = render().into();
        *cache = Some((width, formatting, lines.clone()));
        lines
    }

    fn clear(&mut self) {
        self.0.get_mut().take();
    }
}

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
    pub truncated: bool,
    pub markdown: bool,
    pub role: Role,
    pub tool: Option<Tool>,
    pub edit_diff: Option<String>,
    pub reasoning: Option<Reasoning>,
    cache: RenderCache,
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
            truncated: text.len() > 64 * 1024,
            text: text[..text.floor_char_boundary(text.len().min(64 * 1024))].to_owned(),
            markdown,
            role: Role::Notice,
            tool: None,
            edit_diff: None,
            reasoning: None,
            cache: RenderCache::default(),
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
            + self.edit_diff.as_ref().map_or(0, String::len)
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
    ) -> Arc<[RenderedLine]> {
        self.cache.rows(width, formatting, || render(self))
    }
}

#[derive(Default)]
pub(super) struct Transcript {
    entries: VecDeque<Entry>,
    serial: u64,
    bytes: usize,
    anchor: Option<u64>,
    /// Exclusive last visible row of an anchored entry, counted from the start
    /// so a final answer that grows past a paused stream cannot move the reader.
    anchor_end: Option<usize>,
    preview: bool,
    live_rows: RenderCache,
    edit_previews: BTreeMap<Uuid, String>,
}

impl Transcript {
    pub(super) fn with_edit_previews(edit_previews: BTreeMap<Uuid, String>) -> Self {
        Self {
            edit_previews,
            ..Self::default()
        }
    }

    /// Pair recorded workspace changes with the receipt for the same effect.
    pub(super) fn edit_diff(&mut self, event: &EventBody) -> Option<String> {
        match event {
            EventBody::ToolStarted { id, plan, .. } if plan.effect == Effect::WorkspaceEdit => {
                self.edit_previews.insert(*id, plan.preview.clone());
            }
            EventBody::ToolFinished {
                id: Some(id),
                result,
            } => {
                return self
                    .edit_previews
                    .remove(id)
                    .filter(|_| result.status == Status::Completed);
            }
            EventBody::EffectAcknowledged { id, .. } => {
                self.edit_previews.remove(id);
            }
            _ => {}
        }
        None
    }

    pub(super) fn rendered_live(
        &self,
        width: usize,
        key: u64,
        render: impl FnOnce() -> Vec<RenderedLine>,
    ) -> Arc<[RenderedLine]> {
        self.live_rows.rows(width, key, render)
    }

    pub(super) fn entry(&self, key: EntryKey) -> Option<&Entry> {
        let first = self.entries.front()?.id;
        let index = usize::try_from(key.id.checked_sub(first)?).ok()?;
        self.entries.get(index).filter(|entry| entry.key() == key)
    }

    /// Freeze the bounded stream only when the reader scrolls. It borrows the
    /// next sequence slot and never contributes to history or eviction limits.
    pub(super) fn hold_preview(&mut self, text: &str, summary: &str) {
        if !self.tail() || self.preview || (text.is_empty() && summary.is_empty()) {
            return;
        }
        let mut entry = Entry::assistant(text, summary);
        entry.id = self.serial + 1;
        self.entries.push_back(entry);
        self.preview = true;
    }

    pub(super) fn discard_preview(&mut self) {
        self.live_rows.clear();
        if std::mem::take(&mut self.preview) {
            self.entries.pop_back();
            if self.anchor == Some(self.serial + 1) {
                self.anchor = None;
                self.anchor_end = None;
            }
        }
    }

    pub(super) fn push(&mut self, mut block: Entry) {
        if std::mem::take(&mut self.preview) {
            self.entries.pop_back();
        }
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
                self.anchor_end = None;
            }
        }
    }

    pub(super) fn last(&self) -> Option<&Entry> {
        self.entries.back()
    }

    pub(super) fn tail(&self) -> bool {
        self.anchor.is_none()
    }

    pub(super) fn position(&self) -> Option<(usize, usize)> {
        self.anchor?;
        Some((self.viewport_end()? + 1, self.entries.len()))
    }

    pub(super) fn follow(&mut self) {
        self.discard_preview();
        self.anchor = None;
        self.anchor_end = None;
    }

    pub(super) fn first(&mut self) {
        self.anchor = self.entries.front().map(|entry| entry.id);
        self.anchor_end = None;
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
            self.anchor_end = None;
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
            self.anchor_end = None;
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
                entry.cache.clear();
            }
            if let Some(reasoning) = &mut entry.reasoning {
                reasoning.expanded = Some(!reasoning.expanded.unwrap_or(reasoning_expanded));
                entry.cache.clear();
            }
        }
        self.anchor_end = None;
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
        let mut offset = self
            .anchor_end
            .map_or(0, |end| current_rows.saturating_sub(end));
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
        self.anchor_end = Some(size(index) - offset);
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
        mut render: impl FnMut(&Entry, Option<&Entry>) -> Arc<[RenderedLine]>,
    ) -> Vec<(EntryKey, bool, RenderedLine)> {
        let Some(end) = self.viewport_end() else {
            return Vec::new();
        };
        let mut visible = VecDeque::with_capacity(height);
        for index in (0..=end).rev() {
            let entry = &self.entries[index];
            let selected = self.anchor == Some(entry.id);
            let lines = render(entry, self.entries.get(index + 1));
            // Slice before cloning. A large result may contain tens of thousands of rows.
            let end = if selected {
                self.anchor_end.unwrap_or(lines.len()).min(lines.len())
            } else {
                lines.len()
            };
            let start = end.saturating_sub(height - visible.len());
            for index in (start..end).rev() {
                visible.push_front((
                    entry.key(),
                    selected && index == start,
                    lines[index].clone(),
                ));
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
