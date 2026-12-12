use alsvith_local::config::presentation::ComposerPresentation;
use ratatui::{
    Frame,
    layout::Rect,
    text::{Line, Span},
    widgets::Block,
};

use super::{Palette, View, clipped, composition::ChromeValues, draw_lines, inline, suggestions};
use crate::{safe_text, tui::composer::Composition};

pub(super) struct Composer {
    draft: Composition,
    label: String,
    placeholder: Option<String>,
    attachments: Option<String>,
    suggestions: Vec<Line<'static>>,
    rule: bool,
    padding: u16,
}

impl Composer {
    pub(super) fn new(
        view: &View<'_>,
        values: &ChromeValues<'_, '_>,
        width: usize,
        available: u16,
        transcript_reserve: u16,
        line_limit: u16,
        palette: Palette,
    ) -> Self {
        let labels = &view.settings.presentation.labels;
        let placeholder = (view.editor.text().is_empty()
            && (view.transcript.last().is_some()
                || values.render(&labels.empty_transcript).is_empty()))
        .then(|| values.render(&labels.composer_placeholder));
        let label = values.render(if view.editor.normal {
            &labels.composer_normal
        } else {
            &labels.composer
        });
        let budget = available.saturating_sub(transcript_reserve).max(1);
        let reserve = u16::from(view.suggestions.is_some() && budget > 1);
        let mut extra = budget - 1 - reserve;
        let attachments = if extra > 0 && !view.attachments.is_empty() {
            extra -= 1;
            let names = view
                .attachments
                .iter()
                .map(|name| inline(name))
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("Attached ({})  {names}", view.attachments.len()))
        } else {
            None
        };
        let label = if extra > 0 && !label.trim().is_empty() {
            extra -= 1;
            label
        } else {
            String::new()
        };
        let draft = view
            .editor
            .composition(width, usize::from(line_limit.max(1).min(extra + 1)));
        let remaining = usize::from(extra + 1 + reserve) - draft.rows.len();
        let suggestions = view.suggestions.map_or_else(Vec::new, |menu| {
            suggestions::rows(
                menu,
                &view.settings.presentation.command_suggestions,
                remaining,
                width,
                palette,
            )
        });
        let surface = palette.has_composer_surface();
        let room = remaining.saturating_sub(suggestions.len());
        let density = view.settings.presentation.density;
        let padding = if !surface || line_limit == 1 || width < 32 || available < 14 || room < 2 {
            0
        } else {
            use alsvith_local::config::presentation::Density;
            match density {
                Density::Compact => 0,
                Density::Spacious if room >= 4 && available >= 22 => 2,
                _ => 1,
            }
        };
        let rule = !surface && width >= 16 && available >= 7 && room > 0;
        Self {
            draft,
            label,
            placeholder,
            attachments,
            suggestions,
            rule,
            padding,
        }
    }

    pub(super) fn height(&self) -> u16 {
        self.draft.rows.len() as u16
            + u16::from(!self.label.is_empty())
            + u16::from(self.attachments.is_some())
            + self.suggestions.len() as u16
            + u16::from(self.rule)
            + self.padding * 2
    }

    pub(super) fn draw(
        self,
        frame: &mut Frame<'_>,
        area: Rect,
        gutter: u16,
        focused: bool,
        palette: Palette,
        appearance: &ComposerPresentation,
    ) {
        if area.is_empty() {
            return;
        }
        let width = usize::from(area.width - gutter);
        let inset = || Span::raw(" ".repeat(usize::from(gutter)));
        let focus = if focused {
            palette.heading()
        } else {
            palette.quiet()
        };
        let mut lines = Vec::new();
        if self.rule {
            lines.push(Line::from(vec![inset(), palette.rule(width)]));
        }
        for mut row in self.suggestions {
            row.spans.insert(0, inset());
            lines.push(row);
        }
        let start = lines.len() as u16;
        if palette.has_composer_surface() {
            frame.render_widget(
                Block::default().style(palette.composer()),
                Rect::new(area.x, area.y + start, area.width, area.height - start),
            );
        }
        lines.extend((0..self.padding).map(|_| Line::default()));
        if !self.label.is_empty() {
            lines.push(Line::from(vec![
                inset(),
                Span::styled(clipped(&self.label, width), focus),
            ]));
        }
        let first_input = lines.len() as u16;
        for (index, row) in self.draft.rows.into_iter().enumerate() {
            let prompt = if gutter == 2 && index == 0 {
                if focused {
                    Span::styled("> ", focus)
                } else {
                    Span::styled(". ", focus)
                }
            } else {
                inset()
            };
            let content = if let (0, Some(placeholder)) = (index, &self.placeholder) {
                Span::styled(clipped(placeholder, width), palette.quiet())
            } else {
                Span::raw(safe_text(&row))
            };
            lines.push(Line::from(vec![prompt, content]));
        }
        if let Some(attachments) = self.attachments {
            lines.push(Line::from(vec![
                inset(),
                Span::styled(clipped(&attachments, width), palette.quiet()),
            ]));
        }
        lines.extend((0..self.padding).map(|_| Line::default()));
        draw_lines(frame, area, lines);
        if focused && appearance.focus_rail && gutter > 0 {
            let rail = Rect::new(area.x, area.y + start, 1, area.height - start);
            frame
                .buffer_mut()
                .set_style(rail, palette.style(&appearance.rail_style));
        }

        let (row, column) = self.draft.cursor;
        if focused && usize::from(first_input) + row < usize::from(area.height) && column < width {
            frame.set_cursor_position((
                area.x + gutter + column as u16,
                area.y + first_input + row as u16,
            ));
        }
    }
}
