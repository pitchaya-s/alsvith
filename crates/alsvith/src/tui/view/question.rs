use std::collections::BTreeMap;

use alsvith_core::question::{MAX_ANSWER_BYTES, QuestionMode};
use alsvith_local::config::KeyBinding;
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    text::Line,
    widgets::Clear,
};

use crate::{
    safe_text,
    tui::{keys, questionnaire::Questionnaire},
};

use super::{
    Palette, centered, clipped, draw_lines, gutter, inset, inspection::scroll_hint, key_legend,
    literal_rows,
};

pub(in crate::tui) struct QuestionView<'a> {
    pub form: Option<&'a Questionnaire>,
    pub recipient: &'a str,
    pub origin: Option<&'a str>,
    pub notice: Option<&'a str>,
    pub sending: bool,
}

impl QuestionView<'_> {
    pub(super) fn preferred_height(&self) -> u16 {
        let Some(form) = self.form else { return 9 };
        let (question, draft) = form.current();
        let rows = if draft.text_mode {
            1 + draft.editor.text().lines().take(8).count().max(1)
        } else {
            question
                .choices
                .iter()
                .map(|choice| 1 + usize::from(!choice.detail.is_empty()))
                .sum()
        };
        // Heading, destination, gap, status and controls plus the prompt.
        (5 + question.prompt.lines().take(8).count() + rows).clamp(9, 20) as u16
    }
}

#[derive(Clone, Copy)]
pub(in crate::tui) struct QuestionViewport {
    pub index: usize,
    pub top: usize,
    pub limit: usize,
    pub width: usize,
    pub ready: bool,
}

pub(in crate::tui) fn fits(width: u16, height: u16) -> bool {
    width >= 18 && height >= 6
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &QuestionView<'_>,
    bindings: &BTreeMap<String, KeyBinding>,
    reading_width: Option<u16>,
    palette: Palette,
) -> Option<QuestionViewport> {
    frame.render_widget(Clear, area);
    let area = centered(area, reading_width.unwrap_or(area.width));
    let area = inset(area, gutter(area.width));
    let width = usize::from(area.width);
    let [header, body, status, footer] = Layout::vertical([
        Constraint::Length(area.height.min(2)),
        Constraint::Min(0),
        Constraint::Length(u16::from(area.height >= 5)),
        Constraint::Length(u16::from(area.height >= 4)),
    ])
    .areas(area);
    let title = view.form.map_or_else(
        || "Model questions".into(),
        |form| format!("Question {} of {}", form.index + 1, form.count()),
    );
    let destination = format!(
        "Reply to {}{}",
        safe_text(view.recipient),
        view.origin
            .map_or_else(String::new, |origin| format!(" · {origin}"))
    );
    draw_lines(
        frame,
        header,
        vec![
            Line::styled(clipped(&title, width), palette.heading()),
            Line::styled(clipped(&destination, width), palette.quiet()),
        ],
    );
    let notice = if view.sending {
        Some("Recording response")
    } else {
        view.notice
    };
    if let Some(notice) = notice {
        draw_lines(
            frame,
            status,
            vec![Line::styled(clipped(notice, width), palette.quiet())],
        );
    }
    let Some(form) = view.form else {
        draw_lines(frame, body, vec![Line::raw("Loading question")]);
        draw_lines(
            frame,
            footer,
            vec![key_legend(
                &hint(bindings, "view.dismiss", "back").unwrap_or_default(),
                width,
                false,
                palette,
            )],
        );
        return None;
    };
    if !fits(area.width, area.height) {
        draw_lines(
            frame,
            body,
            vec![Line::raw("Enlarge the terminal to answer")],
        );
        return None;
    }

    let (question, draft) = form.current();
    let mut lines = plain(&question.prompt, width)
        .into_iter()
        .map(Line::raw)
        .collect::<Vec<_>>();
    // On short terminals keep the question and the first editable row together.
    if body.height >= 4 {
        lines.push(Line::default());
    }
    let (focus, cursor) = if draft.text_mode {
        if body.height >= 3 {
            lines.push(Line::styled("Your answer", palette.heading()));
        }
        let draft = draft.editor.composition(width, MAX_ANSWER_BYTES + 1);
        let caret = lines.len() + draft.cursor.0;
        lines.extend(draft.rows.into_iter().map(Line::raw));
        (caret, Some(draft.cursor.1))
    } else {
        let mut focus = lines.len();
        for (index, choice) in question.choices.iter().enumerate() {
            let cursor = if draft.cursor == index { "> " } else { "  " };
            let selection = if question.mode == QuestionMode::Multiple {
                if draft.selected.contains(&index) {
                    "[x] "
                } else {
                    "[ ] "
                }
            } else {
                ""
            };
            let style = if draft.cursor == index {
                focus = lines.len();
                palette.selection()
            } else {
                ratatui::style::Style::default()
            };
            lines.extend(
                plain(&format!("{cursor}{selection}{}", choice.label), width)
                    .into_iter()
                    .map(|line| Line::styled(line, style)),
            );
            if !choice.detail.is_empty() {
                lines.extend(
                    plain(&format!("    {}", choice.detail), width)
                        .into_iter()
                        .map(|line| Line::styled(line, palette.quiet())),
                );
            }
        }
        (focus, None)
    };
    let height = usize::from(body.height);
    let limit = lines.len().saturating_sub(height);
    let top = form
        .scroll
        .unwrap_or_else(|| focus.saturating_sub(height.saturating_sub(1)))
        .min(limit);
    let ready = (top..top + height).contains(&focus) && !view.sending;
    if notice.is_none() {
        let mut hints = Vec::new();
        if limit > 0 {
            let range = format!("{}-{}/{}", top + 1, top + height, lines.len());
            hints.push(match scroll_hint(bindings) {
                Some(keys) => format!("{keys} {range}"),
                None => range,
            });
        }
        if !draft.text_mode
            && let Some(keys) = super::inspection::direction_hint(bindings, "question.move", "move")
        {
            hints.push(keys);
        }
        let hint = hints.join(" · ");
        draw_lines(
            frame,
            status,
            vec![Line::styled(clipped(&hint, width), palette.quiet())],
        );
    }
    if let Some(column) = cursor.filter(|_| ready) {
        frame.set_cursor_position((body.x + column as u16, body.y + (focus - top) as u16));
    }
    draw_lines(
        frame,
        body,
        lines.into_iter().skip(top).take(height).collect(),
    );
    let accept = if form.index + 1 == form.count() {
        "send"
    } else {
        "next"
    };
    let mode = (!draft.text_mode && question.mode == QuestionMode::Multiple)
        .then_some(("question.toggle", "select"));
    let alternate = (question.allow_text && question.mode != QuestionMode::Text).then_some((
        "question.mode",
        if draft.text_mode { "choices" } else { "text" },
    ));
    let newline = draft.text_mode.then_some(("question.newline", "newline"));
    let previous = (form.index > 0).then_some(("question.previous", "previous"));
    let hints = [
        ready.then_some(("question.accept", accept)),
        mode,
        alternate,
        newline,
        previous,
        Some(("question.skip", "skip")),
        Some(("view.dismiss", "back")),
    ]
    .into_iter()
    .flatten()
    .filter_map(|(action, label)| hint(bindings, action, label))
    .collect::<Vec<_>>()
    .join(" | ");
    draw_lines(
        frame,
        footer,
        vec![key_legend(&hints, width, false, palette)],
    );
    Some(QuestionViewport {
        index: form.index,
        top,
        limit,
        width,
        ready,
    })
}

fn plain(text: &str, width: usize) -> Vec<String> {
    text.split('\n')
        .flat_map(|line| literal_rows(&line.replace('\t', "    "), width))
        .collect()
}

fn hint(bindings: &BTreeMap<String, KeyBinding>, action: &str, label: &str) -> Option<String> {
    keys::key_in(bindings, |binding| binding.action() == action).map(|key| format!("{key} {label}"))
}
