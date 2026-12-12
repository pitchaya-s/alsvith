use alsvith_local::config::{PickerPlacement, PromptPlacement, Theme, Ui, presentation::Slot};
use alsvith_protocol::{RememberApproval, TaskTarget};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Modifier, Style},
    text::{Line, Span},
    widgets::Paragraph,
};
use unicode_width::UnicodeWidthStr;

use super::{composer::Editor, entry::Transcript, suggestions::Suggestions};

mod blocks;
mod composer;
mod composition;
mod edit_diff;
mod format;
mod grid;
mod inspection;
mod markdown;
mod organization;
mod palette;
mod panel;
mod picker;
mod plan;
mod question;
mod reasoning;
mod review;
mod suggestions;
mod toast;
mod todo;
mod tool;
mod transcript;
mod user;
mod welcome;

pub(super) use format::{clipped, literal_rows};
use format::{inline, wrapped};
pub(super) use organization::{OrganizationView, fits as organization_fits};
pub(super) use palette::Palette;
pub(super) use plan::{PlanView, fits as plan_fits};
pub(super) use question::{QuestionView, QuestionViewport, fits as question_fits};
pub(super) use review::ReviewContent;
pub(super) use review::review_fits;
pub(super) use transcript::{TranscriptTarget, TranscriptViewport};

#[derive(Default)]
pub(super) struct SessionInfo {
    pub busy: bool,
    pub workspace: String,
    pub agent: String,
    pub model: String,
    pub policy: String,
    pub context: String,
    pub tokens: String,
    pub cost: String,
    pub latency: String,
    pub display: String,
    pub active: Vec<InspectorTask>,
    pub tasks_key: Option<String>,
}

pub(super) struct InspectorTask {
    pub label: String,
    pub detail: String,
    pub target: Option<TaskTarget>,
    pub needs_attention: bool,
}

pub(super) struct View<'a> {
    pub title: &'a str,
    pub metadata: &'a str,
    pub info: SessionInfo,
    pub editor: &'a Editor,
    pub submap: Option<&'a str>,
    pub editor_focused: bool,
    pub transcript: &'a Transcript,
    pub stream: &'a str,
    pub reasoning_stream: &'a str,
    /// The names of the files and pictures attached to the next message.
    pub attachments: Vec<String>,
    pub status: [String; 3],
    pub hints: &'a str,
    pub review_pending: bool,
    pub question_pending: bool,
    pub settings: &'a Ui,
    pub layout: Option<&'a str>,
    /// The theme's name, and its colors when `themes` defines it.
    pub theme_name: &'a str,
    pub theme: Option<&'a Theme>,
    pub suggestions: Option<&'a Suggestions<'a>>,
    pub welcome_commands: Option<&'a [&'a str]>,
    pub clipboard_toast: bool,
    pub panel_focused: bool,
    pub prompt_placement: Option<PromptPlacement>,
    pub panel_switch: Option<&'a str>,
    pub overlay: Option<Overlay<'a>>,
}

impl View<'_> {
    fn needs_attention(&self) -> bool {
        self.review_pending || self.question_pending
    }
    fn conversation_focused(&self) -> bool {
        self.overlay.is_none() || !self.panel_focused
    }
}

pub(super) struct PickerRow {
    pub primary: String,
    pub detail: String,
}

pub(super) enum Overlay<'a> {
    Organization(OrganizationView<'a>),
    Question(QuestionView<'a>),
    Plan(PlanView<'a>),
    Picker {
        title: &'a str,
        query_label: &'a str,
        empty_text: &'a str,
        query: &'a Editor,
        rows: &'a [PickerRow],
        selected: usize,
        loading: bool,
        notice: Option<&'a str>,
        hint: &'a str,
        placement: PickerPlacement,
        /// The most of a row's width, in percent, that names take beside the detail.
        name_share: u8,
    },
    Review {
        content: ReviewContent<'a>,
        origin: Option<&'a str>,
        remember: Option<RememberApproval>,
        deciding: bool,
        scroll: usize,
    },
    Detail {
        title: &'a str,
        body: &'a str,
        scroll: usize,
        dockable: bool,
        /// Color added and removed lines.
        diff: bool,
    },
}

#[derive(Default)]
pub(super) struct Viewports {
    pub transcript: Option<TranscriptViewport>,
    pub composer: Option<Rect>,
    pub dock: Option<Rect>,
    pub shortcuts: Vec<CommandShortcut>,
    pub inspector_tasks: Vec<(Rect, TaskTarget)>,
}

pub(super) struct CommandShortcut {
    pub area: Rect,
    pub name: String,
}

impl Viewports {
    pub(super) fn editor_width(&self) -> Option<usize> {
        self.composer
            .map(|area| usize::from(area.width - gutter(area.width)))
    }
}

#[derive(Default)]
pub(super) struct RenderedFrame {
    pub viewports: Viewports,
    pub overlay_scroll: Option<usize>,
    pub picker_selected: bool,
    pub question: Option<QuestionViewport>,
    pub plan_ready: bool,
}

/// The terminal window's title for this view, from the configured label.
pub(super) fn window_title(view: &View<'_>) -> String {
    let label = &view.settings.presentation.labels.window_title;
    composition::ChromeValues::new(view, u16::MAX).render(label)
}

pub(super) fn render(frame: &mut Frame<'_>, view: &View<'_>) -> RenderedFrame {
    let area = frame.area();
    if area.is_empty() {
        return RenderedFrame::default();
    }
    let palette = Palette::new(view.theme_name, view.theme);
    let inline_prompt = view.panel_focused
        && view.overlay.is_some()
        && view.prompt_placement == Some(PromptPlacement::Inline);
    let rendered = if inline_prompt {
        panel::prompt(frame, area, view, palette)
    } else if view.panel_focused && panel::is_popup(view) {
        if let Some(popup) = panel::popup_area(area, &view.settings.picker) {
            conversation_layout(frame, area, view, palette);
            if palette.has_panel_surface() {
                frame
                    .buffer_mut()
                    .set_style(area, Style::new().add_modifier(Modifier::DIM));
            }
            panel::popup(frame, popup, view, palette)
        } else {
            panel::fullscreen(frame, area, view, palette)
        }
    } else if view.panel_focused && !panel::can_dock(view) && view.overlay.is_some() {
        panel::fullscreen(frame, area, view, palette)
    } else {
        conversation_layout(frame, area, view, palette)
    };
    let settings = &view.settings.presentation.clipboard_toast;
    if view.clipboard_toast && settings.enabled && !inline_prompt {
        toast::render(frame, area, settings, palette);
    }
    rendered
}

fn conversation_layout(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
) -> RenderedFrame {
    let mut name = view.layout.unwrap_or(&view.settings.layout);
    while let Some(layout) = view.settings.layouts.get(name) {
        if let Some(rendered) = grid::render(frame, area, view, palette, layout) {
            return rendered;
        }
        name = &layout.fallback;
    }
    conversation(frame, area, view, palette, name)
}

fn conversation(
    frame: &mut Frame<'_>,
    area: Rect,
    view: &View<'_>,
    palette: Palette,
    layout: &str,
) -> RenderedFrame {
    let terminal_area = area;
    let presentation = &view.settings.presentation;
    let welcome = view.welcome_commands.filter(|_| {
        presentation.welcome.enabled
            && area.height >= 18
            && area.width >= 32
            && matches!(layout, "adaptive" | "conversation" | "split")
            && view.transcript.last().is_none()
            && view.stream.is_empty()
            && view.reasoning_stream.is_empty()
            && (view.overlay.is_none() || panel::is_popup(view))
            && !view.needs_attention()
    });
    let reading_width = welcome
        .map(|_| presentation.welcome.width)
        .or(view.settings.reading_width)
        .or((layout == "focus").then_some(88));
    let padded_area = with_edge_padding(area, presentation.edge_padding);
    let (area, gutter) = prose_area(padded_area, reading_width);
    let text_area = inset(area, gutter);
    let width = usize::from(text_area.width);
    let values = composition::ChromeValues::new(view, area.height);
    let transcript_reserve = if welcome.is_some() {
        let empty = values.render(&presentation.labels.empty_transcript);
        if empty.trim().is_empty() {
            0
        } else {
            wrapped(&empty, width)
                .len()
                .min(usize::from(area.height / 3)) as u16
        }
    } else if area.height >= 10 {
        3
    } else {
        1
    };
    let slots = composition::Composition::new(
        text_area,
        &values,
        palette,
        transcript_reserve,
        welcome,
        layout,
    );
    let line_limit = if matches!(layout, "compact" | "transcript") {
        1
    } else {
        view.settings.composer_lines
    };
    let composer = composer::Composer::new(
        view,
        &values,
        width,
        slots.available(area),
        transcript_reserve,
        line_limit,
        palette,
    );
    let regions = slots.areas(area, composer.height(), welcome.map(|_| transcript_reserve));
    let body = regions[Slot::Transcript.index()];
    let dock_width = match layout {
        "adaptive" => Some(120),
        "split" => Some(90),
        _ => None,
    };
    let dockable = panel::can_dock(view);
    let inspector = (view.overlay.is_none() || panel::is_popup(view))
        && welcome.is_none()
        && !presentation.inspector.is_empty();
    let dock_budget = body.width + (terminal_area.width - padded_area.width);
    let (chat, dock) = if dock_width.is_some_and(|min| dock_budget >= min)
        && terminal_area.height >= 20
        && body.height >= 8
        && (dockable || inspector)
    {
        let right = (dock_budget / 3).clamp(36, if layout == "split" { 64 } else { 52 });
        let [chat, _, panel] = Layout::horizontal([
            Constraint::Min(0),
            Constraint::Length(2),
            Constraint::Length(right),
        ])
        .areas(body);
        (chat, Some(panel))
    } else {
        (body, None)
    };
    if view.panel_focused && dock.is_none() && dockable {
        return panel::fullscreen(frame, terminal_area, view, palette);
    }
    let shortcuts = slots.draw(frame, &regions, gutter);
    let transcript = transcript::render(frame, chat, view, &values, gutter, palette);

    let editor = regions[Slot::Composer.index()];
    composer.draw(
        frame,
        editor,
        gutter,
        view.editor_focused && view.conversation_focused(),
        palette,
        &presentation.composer,
    );
    let mut rendered = RenderedFrame {
        viewports: Viewports {
            transcript,
            composer: Some(editor),
            dock: dock.filter(|_| dockable),
            shortcuts,
            ..Viewports::default()
        },
        ..RenderedFrame::default()
    };
    if let Some(dock) = dock {
        if dockable {
            panel::draw(frame, dock, view, palette, &mut rendered);
        } else {
            rendered.viewports.inspector_tasks = values.inspector(frame, dock, palette);
        }
    }
    rendered
}

fn status_rows(
    status: [String; 3],
    width: usize,
    extra_row: bool,
    palette: Palette,
) -> Vec<Line<'static>> {
    let [left, center, right] = status;
    let present = [&left, &center, &right]
        .into_iter()
        .filter(|text| !text.is_empty())
        .count();
    if present == 0 {
        return Vec::new();
    }
    let width_needed = left.width() + center.width() + right.width() + (present - 1) * 3;
    let muted = Style::new().fg(palette.muted);
    if width_needed <= width {
        let right_start = width - right.width();
        let center_start = (width.saturating_sub(center.width()) / 2)
            .max(left.width() + if left.is_empty() { 0 } else { 3 })
            .min(right_start.saturating_sub(center.width() + if right.is_empty() { 0 } else { 3 }));
        let mut spans = vec![Span::styled(left, muted)];
        let mut used = spans[0].width();
        if !center.is_empty() {
            spans.push(Span::raw(" ".repeat(center_start.saturating_sub(used))));
            used = center_start + center.width();
            spans.push(Span::styled(center, palette.heading()));
        }
        if !right.is_empty() {
            spans.push(Span::raw(" ".repeat(right_start.saturating_sub(used))));
            spans.push(Span::styled(right, muted));
        }
        return vec![Line::from(spans)];
    }

    let paired = |state: &str, rest: &str| {
        if state.is_empty() {
            return Line::styled(compact_fields(rest, width), muted);
        }
        if rest.is_empty() || width < 8 {
            return Line::styled(compact_fields(state, width), palette.heading());
        }
        if state.width() + 3 + 8 > width && state.width() > width / 2 {
            return Line::styled(compact_fields(state, width), palette.heading());
        }
        let state_width = state.width().min(width - 3);
        let state = compact_fields(state, state_width);
        let rest = compact_fields(rest, width - state.width() - 3);
        Line::from(vec![
            Span::styled(state, palette.heading()),
            Span::raw(" | "),
            Span::styled(rest, muted),
        ])
    };
    if extra_row && !right.is_empty() && (!center.is_empty() || !left.is_empty()) {
        return vec![
            paired(&center, &left),
            Line::styled(compact_fields(&right, width), muted),
        ];
    }
    vec![paired(
        &center,
        if right.is_empty() { &left } else { &right },
    )]
}

fn compact_fields(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if let Some((first, remainder)) = text.split_once(" | ") {
        let last = remainder.rsplit(" | ").next().unwrap_or(remainder);
        if width >= 12 {
            let last_width = last.width().min(width / 2);
            return format!(
                "{} | {}",
                clipped(first, width - last_width - 3),
                clipped(last, last_width)
            );
        }
    }
    clipped(text, width)
}

fn key_legend(text: &str, width: usize, alert: bool, palette: Palette) -> Line<'static> {
    let gap = if width < 40 { "  " } else { "   " };
    let fields: Vec<_> = text
        .split(" | ")
        .filter(|field| !field.is_empty())
        .collect();
    let mut chosen = vec![false; fields.len()];
    let mut used = 0;
    // The first action and the last route back to navigation are the most useful at narrow widths.
    let priority = (0..fields.len())
        .take(1)
        .chain((1..fields.len()).rev().take(1))
        .chain(1..fields.len().saturating_sub(1));
    for index in priority {
        let needed = fields[index].width() + if used > 0 { gap.len() } else { 0 };
        if needed <= width.saturating_sub(used) {
            chosen[index] = true;
            used += needed;
        }
    }
    if !chosen.iter().any(|chosen| *chosen) || (alert && !chosen[0]) {
        let style = if alert {
            palette.alert()
        } else {
            palette.quiet()
        };
        return Line::styled(clipped(fields.first().copied().unwrap_or(""), width), style);
    }
    let mut spans = Vec::new();
    for (index, (field, chosen)) in fields.into_iter().zip(chosen).enumerate() {
        if !chosen {
            continue;
        }
        if !spans.is_empty() {
            spans.push(Span::raw(gap));
        }
        let style = if alert && index == 0 {
            palette.alert()
        } else {
            palette.heading()
        };
        let (key, label) = field.split_once(' ').unwrap_or((field, ""));
        spans.push(Span::styled(key.to_owned(), style));
        if !label.is_empty() {
            spans.push(Span::styled(
                format!(" {label}"),
                if alert && index == 0 {
                    style
                } else {
                    palette.quiet()
                },
            ));
        }
    }
    Line::from(spans)
}

fn chrome(text: &str) -> String {
    inline(text)
        .split(" · ")
        .map(str::trim)
        .collect::<Vec<_>>()
        .join(" | ")
        .replace("↑↓", "Up/Down")
        .replace('≈', "~")
}

fn gutter(width: u16) -> u16 {
    width.saturating_sub(1).min(2)
}

fn prose_area(area: Rect, reading_width: Option<u16>) -> (Rect, u16) {
    let gutter = gutter(area.width);
    let available = area.width - gutter;
    let width = available.min(reading_width.unwrap_or(available));
    (centered(area, width + gutter), gutter)
}

fn with_edge_padding(area: Rect, padding: u16) -> Rect {
    let padding = padding.min(area.width.saturating_sub(76) / 2);
    centered(area, area.width - 2 * padding)
}

fn centered(area: Rect, width: u16) -> Rect {
    let width = width.min(area.width);
    Rect::new(
        area.x + (area.width - width) / 2,
        area.y,
        width,
        area.height,
    )
}

fn inset(area: Rect, gutter: u16) -> Rect {
    Rect::new(area.x + gutter, area.y, area.width - gutter, area.height)
}

fn draw_lines(frame: &mut Frame<'_>, area: Rect, lines: Vec<Line<'_>>) {
    if !area.is_empty() {
        frame.render_widget(Paragraph::new(lines), area);
    }
}

#[cfg(test)]
mod tests;
