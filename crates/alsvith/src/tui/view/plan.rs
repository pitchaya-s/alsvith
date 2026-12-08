use alsvith_local::config::Ui;
use alsvith_protocol::{PlanDraft, PlanPhase};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Position, Rect},
    text::Line,
    widgets::Clear,
};

use crate::{safe_text, tui::composer::Editor};

use super::{
    Palette, centered, clipped, draw_lines, gutter, inset,
    inspection::{action_hint, scroll_hint, scroll_lines},
    markdown,
    panel::PanelFocus,
    wrapped,
};

pub(in crate::tui) struct PlanView<'a> {
    pub draft: Option<&'a PlanDraft>,
    pub recipient: &'a str,
    pub notes: Option<&'a Editor>,
    pub notice: Option<&'a str>,
    pub sending: bool,
    pub scroll: usize,
    pub dockable: bool,
}

pub(in crate::tui) fn fits(width: u16, height: u16) -> bool {
    width >= 28 && height >= 7
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &PlanView<'_>,
    settings: &Ui,
    focus: PanelFocus<'_>,
    palette: Palette,
) -> (usize, bool) {
    frame.render_widget(Clear, area);
    let fits = fits(area.width, area.height);
    let area = centered(area, settings.reading_width.unwrap_or(area.width));
    let area = inset(area, gutter(area.width));
    let width = usize::from(area.width);
    let phase = view.draft.map(|draft| draft.summary.phase);
    let title = if view.notes.is_some() {
        "Revision instructions".to_owned()
    } else {
        phase.map_or_else(
            || "Plan review".into(),
            |phase| format!("Plan review · {}", phase.label()),
        )
    };
    let bindings = &settings.keys.plan;
    let hint = |action, label| action_hint(bindings, action, label);
    let mut actions = Vec::new();
    if view.notes.is_some() {
        actions.extend([
            hint("plan.submit_revision", "send revision"),
            hint("editor.newline", "new line"),
        ]);
    } else if !view.sending {
        if phase == Some(PlanPhase::Ready) {
            actions.extend([
                hint("plan.apply", "run plan"),
                hint("plan.revise", "revise"),
            ]);
        }
        if matches!(
            phase,
            Some(PlanPhase::Ready | PlanPhase::Interrupted | PlanPhase::Unavailable)
        ) {
            actions.push(hint("plan.discard", "discard"));
        }
        actions.push(scroll_hint(bindings));
    }
    actions.push(hint("view.dismiss", "back"));
    let hints = actions
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" | ");
    let hints = wrapped(&focus.footer(&hints), width.max(1))
        .into_iter()
        .take(3)
        .map(|line| line.style(palette.quiet()))
        .collect::<Vec<_>>();
    let notice = if view.sending {
        Some("Saving…".into())
    } else {
        view.notice.map(str::to_owned).or_else(|| {
            view.draft
                .and_then(|draft| draft.summary.execution)
                .map(|id| format!("Execution request · {id}"))
        })
    };
    let [header, body, status, footer] = Layout::vertical([
        Constraint::Length(area.height.min(2)),
        Constraint::Min(0),
        Constraint::Length(u16::from(notice.is_some() && area.height >= 5)),
        Constraint::Length((hints.len() as u16).min(area.height.saturating_sub(3))),
    ])
    .areas(area);
    draw_lines(
        frame,
        header,
        vec![
            Line::styled(clipped(&title, width), palette.heading()),
            Line::styled(clipped(view.recipient, width), palette.quiet()),
        ],
    );
    if let Some(notice) = notice {
        draw_lines(
            frame,
            status,
            vec![Line::styled(clipped(&notice, width), palette.quiet())],
        );
    }
    draw_lines(frame, footer, hints);
    if !fits || body.is_empty() {
        draw_lines(
            frame,
            body,
            vec![Line::raw("Enlarge the terminal to review the plan")],
        );
        return (view.scroll, false);
    }
    let height = usize::from(body.height);
    if let Some(notes) = view.notes {
        let composition = notes.composition(width, height);
        draw_lines(
            frame,
            body,
            composition.rows.into_iter().map(Line::raw).collect(),
        );
        if focus.active && !view.sending {
            frame.set_cursor_position(Position::new(
                body.x + composition.cursor.1 as u16,
                body.y + composition.cursor.0 as u16,
            ));
        }
        return (view.scroll, true);
    }
    let lines = match view.draft {
        Some(draft) => match draft.markdown.as_deref() {
            Some(source) => markdown::render(
                &safe_text(source),
                width,
                &settings.presentation.markdown,
                palette,
            )
            .into_iter()
            .map(|row| row.line)
            .collect(),
            None => vec![Line::raw("The turn has yet to save a plan draft.")],
        },
        None if view.notice.is_none() => vec![Line::raw("Loading plan")],
        None => Vec::new(),
    };
    let scroll = view.scroll.min(lines.len().saturating_sub(height));
    draw_lines(frame, body, scroll_lines(lines, scroll, height));
    (scroll, view.draft.is_some())
}
