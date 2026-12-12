use std::{
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use alsvith_local::config::presentation::{Density, Presentation, ToolOutput};
use ratatui::{
    Frame,
    layout::{Position, Rect},
    style::Modifier,
    text::{Line, Span},
};

use super::{
    Palette, View, clipped, composition::ChromeValues, draw_lines, edit_diff::EditDiff,
    format::literal_slices, inline, inspection::diff_style, literal_rows, markdown, reasoning,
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
            |entry, next| content.entry_lines(entry, next, false).len(),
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
        presentation.labels.assistant.hash(&mut hash);
        presentation.collapsed_marker.hash(&mut hash);
        presentation.expanded_marker.hash(&mut hash);
        presentation.tool_preview.hash(&mut hash);
        presentation.edit_preview.hash(&mut hash);
        presentation.density.hash(&mut hash);
        presentation.tool_title.hash(&mut hash);
        presentation.renderers.hash(&mut hash);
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
        streaming: bool,
    ) -> Arc<[RenderedLine]> {
        let gap = next.map_or(streaming, |next| {
            next.tool.is_none() || entry.role == Role::User
        });
        let spacing = match self.presentation.density {
            Density::Compact => 0,
            Density::Standard => 1,
            Density::Spacious => 2,
        };
        let width = self.viewport.width;
        entry.rendered(width, self.formatting ^ u64::from(gap), |entry| {
            let mut lines = if entry.role == Role::User {
                user::render(&entry.text, width, self.presentation, self.viewport.palette)
            } else {
                self.response_lines(entry)
            };
            if entry.truncated && entry.tool.as_ref().is_none_or(|tool| tool.expanded) {
                lines.push(
                    Line::styled(
                        clipped("Output limited to 64 KiB", width),
                        self.viewport.palette.alert(),
                    )
                    .into(),
                );
            }
            if gap {
                lines.resize_with(lines.len() + spacing, RenderedLine::default);
            }
            if lines.is_empty() {
                lines.push(RenderedLine::default());
            }
            lines
        })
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
                    applied_edit: entry.edit_diff.is_some(),
                }
                .heading(self.presentation, width, palette)
                .into(),
            );
            if let Some(diff) = &entry.edit_diff
                && (tool.expanded || self.presentation.edit_preview > 0)
            {
                let limit = (!tool.expanded).then_some(self.presentation.edit_preview);
                if let Some(edit) = EditDiff::parse(diff) {
                    lines.extend(
                        edit.rows(width, palette, tool.expanded, limit)
                            .into_iter()
                            .map(RenderedLine::from),
                    );
                } else {
                    let diff = crate::review_text(diff).replace('\t', "\\t");
                    let mut rows = diff.lines().flat_map(|line| {
                        let style = diff_style(line, palette);
                        literal_slices(line, width)
                            .map(move |row| Line::styled(row.to_owned(), style).into())
                    });
                    lines.extend(rows.by_ref().take(limit.map_or(usize::MAX, usize::from)));
                    if rows.next().is_some() {
                        lines.push(
                            Line::styled(
                                clipped("  More changes · expand to view", width),
                                palette.quiet(),
                            )
                            .into(),
                        );
                    }
                }
            } else if !tool.expanded && self.presentation.tool_preview > 0 && !entry.text.is_empty()
            {
                let limit = usize::from(self.presentation.tool_preview);
                let mut preview = entry.text.lines();
                for line in preview.by_ref().take(limit) {
                    lines.push(
                        Line::styled(
                            clipped(&format!("  {}", inline(line)), width),
                            palette.quiet(),
                        )
                        .into(),
                    );
                }
                if preview.next().is_some() || entry.truncated {
                    lines.push(Line::styled(clipped("  ... more", width), palette.quiet()).into());
                }
            }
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
            if let Some(summary) = &entry.reasoning {
                lines.extend(reasoning::render(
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
                lines.extend(todo::render(list, width, &self.presentation.todo, palette));
            } else if !entry.text.is_empty() {
                let output = if entry.markdown {
                    ToolOutput::Markdown
                } else if entry.tool.is_some() {
                    self.presentation
                        .renderers
                        .get(&entry.label)
                        .map_or_else(ToolOutput::default, |renderer| renderer.output)
                } else {
                    ToolOutput::Plain
                };
                let answer = match output {
                    ToolOutput::Markdown => {
                        markdown::render(&entry.text, width, &self.presentation.markdown, palette)
                    }
                    ToolOutput::Plain => markdown::plain(&entry.text, width),
                    ToolOutput::Diff => entry
                        .text
                        .lines()
                        .flat_map(|line| {
                            let style = diff_style(line, palette);
                            literal_rows(&line.replace('\t', "    "), width)
                                .into_iter()
                                .map(move |row| Line::styled(row, style).into())
                        })
                        .collect(),
                };
                lines.extend(answer);
            }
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
        palette,
    };
    let active = view.conversation_focused() && !view.editor_focused;
    let presentation = &view.settings.presentation;
    let content = TranscriptContent::new(geometry, presentation);
    let mut live = Vec::new();
    if view.transcript.tail() && (!view.stream.is_empty() || !view.reasoning_stream.is_empty()) {
        let mut key = DefaultHasher::new();
        content.formatting.hash(&mut key);
        view.stream.hash(&mut key);
        view.reasoning_stream.hash(&mut key);
        let rows = view.transcript.rendered_live(width, key.finish(), || {
            let mut lines = reasoning::render(
                view.reasoning_stream,
                width,
                presentation,
                palette,
                presentation.reasoning.expanded,
            );
            if !view.stream.is_empty() {
                lines.extend(markdown::render(
                    view.stream,
                    width,
                    &presentation.markdown,
                    palette,
                ));
            }
            lines
        });
        let label = values.render(&presentation.labels.streaming);
        let labeled = !view.stream.is_empty() && !label.trim().is_empty() && height > 1;
        if labeled {
            live.push(Line::styled(clipped(&label, width), palette.quiet()).into());
        }
        let skip = (rows.len() + live.len()).saturating_sub(height);
        live.extend(rows[skip..].iter().cloned());
        live.iter_mut()
            .for_each(|line| indent(line, gutter, false, palette));
    }
    let mut rows = Vec::new();
    let mut lines = if live.len() < height {
        view.transcript
            .visible(height - live.len(), |entry, next| {
                content.entry_lines(entry, next, !live.is_empty())
            })
            .into_iter()
            .map(|(entry, selected, mut line)| {
                if active && selected {
                    line.line.style = line.line.style.add_modifier(Modifier::BOLD);
                }
                indent(&mut line, gutter, selected && active, palette);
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
