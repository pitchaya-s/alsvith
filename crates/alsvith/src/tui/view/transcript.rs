use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use alsvith_local::config::presentation::Presentation;
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Modifier,
    text::{Line, Span},
};

use super::{
    Palette, View, clipped, composition::ChromeValues, draw_lines, inline, markdown, reasoning,
    todo, tool::ToolView, user, wrapped,
};
use crate::tui::{
    entry::{Entry, EntryKey, Role, Transcript},
    rendered::{LinkRegion, RenderedLine},
};

#[derive(Clone, Copy)]
struct TranscriptGeometry {
    width: usize,
    height: usize,
    gutter: u16,
    palette: Palette,
}

#[derive(Clone, Copy)]
pub(in crate::tui) enum TranscriptTarget {
    Entry(EntryKey),
    Stream,
}

pub(in crate::tui) struct TranscriptViewport {
    geometry: TranscriptGeometry,
    area: Rect,
    rows: Vec<(TranscriptTarget, Vec<LinkRegion>)>,
}

impl TranscriptViewport {
    pub(in crate::tui) fn contains(&self, position: Position) -> bool {
        self.area.contains(position)
    }

    pub(in crate::tui) fn target_at(
        &self,
        column: u16,
        row: u16,
    ) -> Option<(TranscriptTarget, Option<Arc<str>>)> {
        self.area
            .contains(Position::new(column, row))
            .then_some(())?;
        let (target, links) = self.rows.get(usize::from(row - self.area.y))?;
        let column = usize::from(column - self.area.x);
        let url = links
            .iter()
            .find(|link| link.columns.contains(&column))
            .map(|link| link.url.clone());
        Some((*target, url))
    }

    pub(in crate::tui) fn scroll(
        &self,
        transcript: &mut Transcript,
        presentation: &Presentation,
        direction: isize,
        page: bool,
    ) {
        let rows = if page {
            self.geometry.height.saturating_sub(1).max(1)
        } else {
            3
        };
        let content = TranscriptContent::new(self.geometry, presentation);
        transcript.scroll(
            direction * rows as isize,
            self.geometry.height,
            |entry, next| content.entry_lines(entry, next, false, false).len(),
        );
    }
}

struct TranscriptContent<'a> {
    viewport: TranscriptGeometry,
    presentation: &'a Presentation,
    formatting: u64,
}

impl<'a> TranscriptContent<'a> {
    fn new(viewport: TranscriptGeometry, presentation: &'a Presentation) -> Self {
        let mut hash = DefaultHasher::new();
        viewport.palette.hash(&mut hash);
        presentation.markdown.hash(&mut hash);
        presentation.reasoning.hash(&mut hash);
        presentation.todo.hash(&mut hash);
        presentation.user_message.hash(&mut hash);
        presentation.labels.user.hash(&mut hash);
        Self {
            viewport,
            presentation,
            formatting: hash.finish(),
        }
    }

    fn entry_lines(
        &self,
        entry: &Entry,
        next: Option<&Entry>,
        selected: bool,
        streaming: bool,
    ) -> Vec<RenderedLine> {
        let next_is_tool = next
            .map(|entry| entry.tool.is_some())
            .or(streaming.then_some(false));
        let gap =
            next_is_tool == Some(false) || (next_is_tool.is_some() && entry.role == Role::User);
        let mut lines = if entry.role == Role::User {
            entry.rendered(self.viewport.width, self.formatting, |entry| {
                user::render(
                    &entry.text,
                    self.viewport.width,
                    self.presentation,
                    self.viewport.palette,
                )
            })
        } else {
            self.response_lines(entry)
        };
        for (index, line) in lines.iter_mut().enumerate() {
            if selected && index == 0 {
                line.line.style = line.line.style.add_modifier(Modifier::BOLD);
            }
            indent(
                line,
                self.viewport.gutter,
                selected && index == 0,
                self.viewport.palette,
            );
        }
        if gap || lines.is_empty() {
            lines.push(RenderedLine::default());
        }
        lines
    }

    fn response_lines(&self, entry: &Entry) -> Vec<RenderedLine> {
        let width = self.viewport.width;
        let palette = self.viewport.palette;
        let mut lines = Vec::new();
        let show_content = if let Some(tool) = &entry.tool {
            lines.push(
                ToolView {
                    label: &entry.label,
                    tool,
                }
                .heading(self.presentation, width, palette)
                .into(),
            );
            tool.expanded
        } else {
            let label = inline(if entry.role == Role::Assistant {
                &self.presentation.labels.assistant
            } else {
                &entry.label
            });
            if !label.is_empty() {
                lines.push(Line::styled(clipped(&label, width), palette.quiet()).into());
            }
            true
        };
        if show_content && (!entry.text.is_empty() || entry.reasoning.is_some()) {
            lines.extend(entry.rendered(width, self.formatting, |entry| {
                let mut content = Vec::new();
                if let Some(summary) = &entry.reasoning {
                    content.extend(reasoning::render(
                        &summary.text,
                        width,
                        self.presentation,
                        palette,
                        summary
                            .expanded
                            .unwrap_or(self.presentation.reasoning.expanded),
                    ));
                }
                if let Some(list) = entry.tool.as_ref().and_then(|tool| tool.todo.as_ref()) {
                    content.extend(todo::render(list, width, &self.presentation.todo, palette));
                } else if !entry.text.is_empty() {
                    let answer = if entry.markdown {
                        markdown::render(&entry.text, width, &self.presentation.markdown, palette)
                    } else {
                        markdown::plain(&entry.text, width)
                    };
                    content.extend(answer);
                }
                content
            }));
        }
        lines
    }
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    values: &ChromeValues<'_, '_>,
    gutter: u16,
    palette: Palette,
) -> Option<TranscriptViewport> {
    if area.is_empty() {
        return None;
    }
    let width = usize::from(area.width - gutter);
    let height = usize::from(area.height);
    let geometry = TranscriptGeometry {
        width,
        height,
        gutter,
        palette,
    };
    let active = view.conversation_focused() && !view.editor_focused;
    let presentation = &view.settings.presentation;
    let content = TranscriptContent::new(geometry, presentation);
    let mut live = Vec::new();
    if view.transcript.tail() && (!view.stream.is_empty() || !view.reasoning_stream.is_empty()) {
        live = reasoning::render(
            view.reasoning_stream,
            width,
            presentation,
            palette,
            presentation.reasoning.expanded,
        );
        if !view.stream.is_empty() {
            live.extend(markdown::render(
                view.stream,
                width,
                &presentation.markdown,
                palette,
            ));
        }
        let label = values.render(&presentation.labels.streaming);
        let labeled = !view.stream.is_empty() && !label.trim().is_empty() && height > 1;
        if labeled {
            live.insert(
                0,
                Line::styled(clipped(&label, width), palette.quiet()).into(),
            );
        }
        if live.len() > height {
            let start = usize::from(labeled);
            live.drain(start..start + live.len() - height);
        }
        live.iter_mut()
            .for_each(|line| indent(line, gutter, false, palette));
    }
    let mut rows = Vec::new();
    let mut lines = if live.len() < height {
        view.transcript
            .visible(height - live.len(), |entry, next, selected| {
                content.entry_lines(entry, next, selected && active, !live.is_empty())
            })
            .into_iter()
            .map(|(entry, line)| {
                rows.push((TranscriptTarget::Entry(entry), line.links));
                line.line
            })
            .collect()
    } else {
        Vec::new()
    };
    lines.extend(live.into_iter().map(|line| {
        rows.push((TranscriptTarget::Stream, line.links));
        line.line
    }));
    if lines.is_empty() {
        lines = wrapped(&values.render(&presentation.labels.empty_transcript), width)
            .into_iter()
            .map(|line| {
                let mut line = RenderedLine::from(line);
                line.line.style = palette.quiet();
                indent(&mut line, gutter, false, palette);
                line.line
            })
            .collect();
    }
    draw_lines(frame, area, lines);
    Some(TranscriptViewport {
        geometry,
        area,
        rows,
    })
}

fn indent(line: &mut RenderedLine, gutter: u16, selected: bool, palette: Palette) {
    if gutter > 0 {
        let marker = match (selected, gutter) {
            (true, 1) => ">",
            (true, _) => "> ",
            (false, 1) => " ",
            (false, _) => "  ",
        };
        line.prepend(Span::styled(marker, palette.heading()));
    } else if selected {
        line.line.style = line.line.style.add_modifier(Modifier::REVERSED);
    }
}
