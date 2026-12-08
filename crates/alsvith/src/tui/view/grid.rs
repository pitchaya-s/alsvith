use std::ops::Range;

use alsvith_local::config::GridLayout;
use ratatui::{Frame, layout::Rect, text::Line};

use super::{
    Palette, RenderedFrame, View, Viewports, composer::Composer, composition::ChromeValues,
    draw_lines, gutter, inset, panel, prose_area, transcript,
};

mod tracks;

use tracks::Band;

struct TextPanel<'a> {
    name: &'a str,
    rows: Range<usize>,
    columns: Band,
    lines: Vec<Line<'static>>,
}

struct Grid<'a> {
    area: Rect,
    rows: Vec<Band>,
    text: Vec<TextPanel<'a>>,
    transcript: Rect,
    composer: Rect,
    input: Composer,
    inspector: Option<Rect>,
    review_hint: Vec<Line<'static>>,
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
    layout: &GridLayout,
) -> Option<RenderedFrame> {
    let values = ChromeValues::new(view, area.height);
    let grid = Grid::new(area, view, &values, palette, layout)?;
    let dock = grid.inspector.filter(|slot| panel::fits(view, *slot));
    if view.panel_focused && dock.is_none() && view.overlay.is_some() {
        return Some(panel::fullscreen(frame, area, view, palette));
    }

    for panel in grid.text {
        if dock.is_some() && panel.name == "inspector" {
            continue;
        }
        let slot = region(
            grid.area,
            panel.columns,
            tracks::span(&grid.rows, panel.rows),
        );
        draw_lines(frame, inset(slot, gutter(slot.width)), panel.lines);
    }
    if !grid.review_hint.is_empty() {
        let slot = Rect::new(area.x, area.bottom() - 1, area.width, 1);
        draw_lines(frame, inset(slot, gutter(slot.width)), grid.review_hint);
    }

    let (chat, chat_gutter) = prose_area(grid.transcript, view.settings.reading_width);
    let (editor, editor_gutter) = prose_area(grid.composer, view.settings.reading_width);
    let transcript = transcript::render(frame, chat, view, &values, chat_gutter, palette);
    grid.input.draw(
        frame,
        editor,
        editor_gutter,
        view.editor_focused && view.conversation_focused(),
        palette,
        &view.settings.presentation.composer,
    );
    let mut rendered = RenderedFrame {
        viewports: Viewports {
            transcript,
            composer: Some(editor),
            dock,
            ..Viewports::default()
        },
        ..RenderedFrame::default()
    };
    if let Some(dock) = dock {
        panel::draw(frame, dock, view, palette, &mut rendered);
    }
    Some(rendered)
}

impl<'a> Grid<'a> {
    fn new(
        mut area: Rect,
        view: &View<'_>,
        values: &ChromeValues<'_, '_>,
        palette: Palette,
        layout: &'a GridLayout,
    ) -> Option<Self> {
        if area.width < layout.min_width || area.height < layout.min_height {
            return None;
        }
        let review_hint = if view.needs_attention()
            && view.conversation_focused()
            && !layout.panels.contains_key("hints")
        {
            values.panel_rows(
                "hints",
                &[],
                usize::from(area.width - gutter(area.width)),
                palette,
            )
        } else {
            Vec::new()
        };
        area.height = area.height.saturating_sub(review_hint.len() as u16);
        let columns = tracks::bands(&layout.columns, &[], area.width, layout.column_gap)?;
        let mut content = vec![0; layout.rows.len()];
        let mut text = Vec::new();
        for (name, panel) in &layout.panels {
            if matches!(name.as_str(), "composer" | "transcript") {
                continue;
            }
            let columns = tracks::span(&columns, panel.columns());
            let width = usize::from(columns.size - gutter(columns.size));
            let lines = values.panel_rows(name, &panel.components, width, palette);
            let rows = panel.rows();
            content[rows.start] =
                content[rows.start].max(lines.len().try_into().unwrap_or(u16::MAX));
            text.push(TextPanel {
                name,
                rows,
                columns,
                lines,
            });
        }

        let composer = &layout.panels["composer"];
        let composer_columns = tracks::span(&columns, composer.columns());
        let (editor, editor_gutter) = prose_area(
            Rect::new(0, 0, composer_columns.size, 1),
            view.settings.reading_width,
        );
        let width = usize::from(editor.width - editor_gutter);
        let measure = |height| {
            Composer::new(
                view,
                values,
                width,
                height,
                0,
                view.settings.composer_lines,
                palette,
            )
        };
        let mut measured = None;
        let composer_row = composer.rows().start;
        if layout.rows[composer_row].content() {
            let outside = tracks::minimum(&layout.rows, &content, layout.row_gap)
                - u64::from(content[composer_row]);
            let available = u64::from(area.height).checked_sub(outside)? as u16;
            if available == 0 {
                return None;
            }
            let input = measure(available);
            content[composer_row] = content[composer_row].max(input.height());
            measured = Some(input);
        }
        let rows = tracks::bands(&layout.rows, &content, area.height, layout.row_gap)?;
        let place = |name| {
            let panel = layout.panels.get(name)?;
            let column = tracks::span(&columns, panel.columns());
            let row = tracks::span(&rows, panel.rows());
            Some(region(area, column, row))
        };
        let transcript = place("transcript")?;
        let composer = place("composer")?;
        let inspector = place("inspector");
        let input = measured.unwrap_or_else(|| measure(composer.height));
        Some(Self {
            area,
            rows,
            text,
            transcript,
            composer,
            input,
            inspector,
            review_hint,
        })
    }
}

fn region(area: Rect, columns: Band, rows: Band) -> Rect {
    Rect::new(
        area.x + columns.start,
        area.y + rows.start,
        columns.size,
        rows.size,
    )
}
