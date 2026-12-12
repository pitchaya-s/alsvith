use alsvith_local::config::{PickerDefaults, PickerPlacement};
use ratatui::{
    Frame,
    layout::Rect,
    widgets::{Block, BorderType, Borders, Clear, Padding},
};

use super::{Overlay, Palette, RenderedFrame, View, inspection, picker, plan, question, review};

#[derive(Clone, Copy)]
pub(super) struct PanelFocus<'a> {
    pub active: bool,
    pub(super) shortcut: Option<&'a str>,
}

impl PanelFocus<'_> {
    pub(super) fn footer(self, hint: &str) -> String {
        if !self.active {
            return self
                .shortcut
                .map_or_else(String::new, |key| format!("{key} focus panel"));
        }
        let Some(key) = self.shortcut else {
            return hint.to_owned();
        };
        if hint.is_empty() {
            format!("{key} chat")
        } else {
            format!("{hint} | {key} chat")
        }
    }
}

fn minimum(view: &View<'_>) -> Option<(u16, u16)> {
    match &view.overlay {
        Some(Overlay::Detail { dockable: true, .. }) => Some((20, 4)),
        Some(Overlay::Plan(plan)) if plan.dockable => Some((30, 8)),
        Some(Overlay::Picker {
            placement: PickerPlacement::Inspector,
            ..
        }) => Some((30, 8)),
        _ => None,
    }
}

pub(super) fn can_dock(view: &View<'_>) -> bool {
    minimum(view).is_some()
}

pub(super) fn is_popup(view: &View<'_>) -> bool {
    matches!(
        view.overlay,
        Some(Overlay::Picker {
            placement: PickerPlacement::Popup,
            ..
        })
    )
}

pub(super) fn popup_area(area: Rect, settings: &PickerDefaults) -> Option<Rect> {
    if area.width < 52 || area.height < 16 {
        return None;
    }
    let mut popup = super::centered(area, (area.width - 8).min(settings.popup_width));
    popup.height = (area.height - 6).min(settings.popup_height);
    popup.y += (area.height - popup.height) / 3;
    Some(popup)
}

pub(super) fn popup(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
) -> RenderedFrame {
    let block = if palette.has_panel_surface() {
        Block::new()
            .style(palette.panel())
            .padding(Padding::uniform(1))
    } else {
        Block::new()
            .style(palette.panel())
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(palette.quiet())
    };
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let mut rendered = RenderedFrame::default();
    draw(frame, inner, view, palette, &mut rendered);
    rendered
}

pub(super) fn fits(view: &View<'_>, area: Rect) -> bool {
    minimum(view).is_some_and(|(width, height)| area.width >= width && area.height >= height)
}

/// Keep input exclusive to the prompt. The transcript is live, but exposing
/// composer or dock hit targets here would let clicks change the input owner.
pub(super) fn prompt(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
) -> RenderedFrame {
    use super::{
        composition::ChromeValues, draw_lines, inset, prose_area, transcript, with_edge_padding,
    };
    use ratatui::text::Line;

    let (minimum, desired) = match &view.overlay {
        Some(Overlay::Question(question)) => (6, question.preferred_height()),
        Some(Overlay::Picker { rows, .. }) => (6, 5 + rows.len().min(8) as u16),
        Some(Overlay::Review {
            content: review::ReviewContent::Tool(request),
            ..
        }) => (
            review::MIN_HEIGHT,
            (if request.plan.effect == alsvith_protocol::Effect::WorkspaceEdit {
                6
            } else {
                9
            }) + request.plan.preview.lines().take(12).count() as u16,
        ),
        // Keep the loading state in the same region as the approval.
        _ => (review::MIN_HEIGHT, review::MIN_HEIGHT),
    };
    let height = desired.min(area.height / 2).max(minimum);
    if area.height < height + 3 {
        return fullscreen(frame, area, view, palette);
    }
    let layout = view.layout.unwrap_or(&view.settings.layout);
    let reading_width = view
        .settings
        .reading_width
        .or((layout == "focus").then_some(88));
    let (mut chat, gutter) = prose_area(
        with_edge_padding(area, view.settings.presentation.edge_padding),
        reading_width,
    );
    chat.height -= height + 1;
    let values = ChromeValues::new(view, area.height);
    let column = inset(chat, gutter);
    if chat.height >= 6
        && !matches!(layout, "focus" | "transcript")
        && view
            .settings
            .presentation
            .slots
            .contains(&super::Slot::Header)
    {
        let header = values.panel_rows("header", &[], usize::from(column.width), palette);
        let rows = header.len().min(usize::from(chat.height - 4)) as u16;
        draw_lines(
            frame,
            Rect {
                height: rows,
                ..column
            },
            header,
        );
        chat.y += rows;
        chat.height -= rows;
    }
    let transcript = transcript::render(frame, chat, view, &values, gutter, palette);
    let rule = Rect {
        y: chat.bottom(),
        height: 1,
        ..column
    };
    let mut prompt = Rect {
        y: rule.bottom(),
        height,
        ..area
    };
    let review_card = matches!(view.overlay, Some(Overlay::Review { .. }))
        && review::review_fits(chat.width, height);
    if review_card {
        prompt = super::centered(prompt, chat.width.min(104));
    }
    if !review_card || !palette.has_panel_surface() {
        draw_lines(
            frame,
            rule,
            vec![Line::from(palette.rule(usize::from(rule.width)))],
        );
    }
    let mut rendered = RenderedFrame::default();
    rendered.viewports.transcript = transcript;
    draw(frame, prompt, view, palette, &mut rendered);
    rendered
}

pub(super) fn fullscreen(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
) -> RenderedFrame {
    let mut rendered = RenderedFrame::default();
    draw(frame, area, view, palette, &mut rendered);
    rendered
}

pub(super) fn draw(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
    rendered: &mut RenderedFrame,
) {
    let focus = PanelFocus {
        active: view.panel_focused,
        shortcut: view
            .panel_switch
            .filter(|_| rendered.viewports.dock.is_some()),
    };
    let keys = &view.settings.keys;
    match &view.overlay {
        Some(Overlay::Organization(organization)) => {
            super::organization::render(frame, area, organization, &keys.organization, palette);
        }
        Some(Overlay::Question(form)) => {
            rendered.question = question::render(
                frame,
                area,
                form,
                &keys.question,
                view.settings.reading_width,
                palette,
            );
        }
        Some(Overlay::Plan(plan)) => {
            let (scroll, ready) = plan::render(frame, area, plan, view.settings, focus, palette);
            rendered.overlay_scroll = Some(scroll);
            rendered.plan_ready = ready;
        }
        Some(overlay @ Overlay::Picker { .. }) => {
            rendered.picker_selected = picker::render(frame, area, overlay, focus, palette);
        }
        Some(Overlay::Detail {
            title,
            body,
            scroll,
            diff,
            ..
        }) => {
            rendered.overlay_scroll = Some(inspection::render(
                frame,
                area,
                inspection::Detail {
                    title,
                    body,
                    scroll: *scroll,
                    diff: *diff,
                },
                &keys.detail,
                focus,
                palette,
            ));
        }
        Some(Overlay::Review {
            content,
            origin,
            remember,
            deciding,
            scroll,
        }) => {
            let area = if view.prompt_placement == Some(super::PromptPlacement::Inline) {
                area
            } else {
                super::centered(area, 104)
            };
            rendered.overlay_scroll = review::render(
                frame,
                area,
                review::Preview {
                    content: *content,
                    origin: *origin,
                    remember: *remember,
                    deciding: *deciding,
                    scroll: *scroll,
                },
                &keys.review,
                palette,
            );
        }
        None => {}
    }
}
