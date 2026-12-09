use alsvith_local::config::PickerPlacement;
use ratatui::{Frame, layout::Rect};

use super::{Overlay, Palette, RenderedFrame, View, inspection, picker, plan, question, review};

#[derive(Clone, Copy)]
pub(super) struct PanelFocus<'a> {
    pub active: bool,
    shortcut: Option<&'a str>,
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

pub(super) fn fits(view: &View<'_>, area: Rect) -> bool {
    minimum(view).is_some_and(|(width, height)| area.width >= width && area.height >= height)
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
