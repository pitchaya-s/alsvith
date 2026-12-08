use std::collections::BTreeMap;

use alsvith_local::config::KeyBinding;
use ratatui::{
    Frame,
    layout::Rect,
    style::Style,
    text::{Line, Span},
};

use crate::{safe_text, tui::composer::Editor};

use super::{Palette, centered, clipped, draw_lines, inspection::action_hint, key_legend, wrapped};

pub(crate) struct OrganizationView<'a> {
    pub fields: &'a [Editor; 3],
    pub selected: usize,
    pub archived: bool,
    pub saving: bool,
    pub notice: Option<&'a str>,
}

pub(crate) fn fits(width: u16, height: u16) -> bool {
    width >= 34 && height >= 11
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &OrganizationView<'_>,
    bindings: &BTreeMap<String, KeyBinding>,
    palette: Palette,
) {
    let width = usize::from(area.width);
    if !fits(area.width, area.height) {
        draw_lines(
            frame,
            area,
            vec![
                Line::styled(clipped("Conversation details", width), palette.heading()),
                Line::raw(clipped("Resize to edit the details", width)),
            ],
        );
        return;
    }
    let area = centered(area, 78);
    let width = usize::from(area.width);
    let field_width = width.saturating_sub(14);
    let labels = [
        ("Title", "Automatic"),
        ("Folder", "Root"),
        ("Tags", "Comma-separated labels"),
    ];
    let mut lines = vec![
        Line::styled("Conversation details", palette.heading()),
        Line::default(),
    ];
    let mut cursor = None;
    for (index, (editor, (label, placeholder))) in view.fields.iter().zip(labels).enumerate() {
        let focused = view.selected == index;
        let composition = editor.composition(field_width, 1);
        let (text, style) = if editor.text().is_empty() {
            (clipped(placeholder, field_width), palette.quiet())
        } else {
            (
                safe_text(composition.rows.first().map_or("", String::as_str)),
                Style::default(),
            )
        };
        if focused && !view.saving {
            cursor = Some((
                area.x + 14 + composition.cursor.1.min(field_width.saturating_sub(1)) as u16,
                area.y + lines.len() as u16,
            ));
        }
        lines.push(Line::from(vec![
            field_label(label, focused, palette),
            Span::styled(text, style),
        ]));
    }
    lines.push(Line::from(vec![
        field_label("Status", view.selected == 3, palette),
        Span::raw(if view.archived {
            "[x] Archived"
        } else {
            "[ ] Active"
        }),
    ]));
    lines.push(Line::default());
    if let Some(notice) = view.notice {
        lines.extend(
            wrapped(notice, width)
                .into_iter()
                .map(|line| line.style(palette.alert())),
        );
    }
    lines.truncate(usize::from(area.height.saturating_sub(1)));
    let hint = if view.saving {
        "Saving conversation details".to_owned()
    } else {
        [
            action_hint(bindings, "organization.save", "save"),
            action_hint(bindings, "organization.next", "next"),
            (view.selected == 3)
                .then(|| action_hint(bindings, "organization.toggle_archive", "toggle"))
                .flatten(),
            action_hint(bindings, "view.dismiss", "back"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("   ")
    };
    lines.push(key_legend(&hint, width, false, palette));
    draw_lines(frame, area, lines);
    if let Some(cursor) = cursor {
        frame.set_cursor_position(cursor);
    }
}

fn field_label(label: &str, focused: bool, palette: Palette) -> Span<'static> {
    let marker = if focused { "> " } else { "  " };
    let style = if focused {
        palette.heading()
    } else {
        palette.quiet()
    };
    Span::styled(format!("{marker}{label:<12}"), style)
}
