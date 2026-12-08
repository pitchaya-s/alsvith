//! Responsive setup views and theme styles.

use alsvith_local::config::{
    OnboardingPrompt::{
        SetupBrand, SetupChooseHint, SetupClipboardUnavailable, SetupCopyHint, SetupEmpty,
        SetupLinkCopied, SetupMaskedHelp, SetupSearch, SetupTextHint, SetupWaitingHint,
    },
    OnboardingSettings, Theme, Ui,
};
use ratatui::{
    Frame,
    layout::Rect,
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Padding, Paragraph},
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

use super::input::{Edit, Picker};

const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);

pub(super) struct Appearance {
    pub(super) settings: OnboardingSettings,
    accent: Style,
    muted: Style,
    warning: Style,
    width: u16,
    compact: bool,
    split: bool,
}

impl Appearance {
    pub(super) fn new(ui: &Ui, theme: Option<&Theme>) -> Self {
        let color =
            ui.theme != "mono" && std::env::var_os("NO_COLOR").is_none_or(|value| value.is_empty());
        let style = |value: Option<&str>, fallback: Color| {
            if color {
                Style::new().fg(value
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(fallback))
            } else {
                Style::new()
            }
        };
        Self {
            settings: ui.onboarding.clone(),
            accent: style(
                theme.and_then(|theme| theme.accent.as_deref()),
                Color::Magenta,
            ),
            muted: style(theme.and_then(|theme| theme.muted.as_deref()), Color::Reset),
            warning: style(
                theme.and_then(|theme| theme.warning.as_deref()),
                Color::Yellow,
            ),
            width: ui.reading_width.unwrap_or(96),
            compact: ui.layout == "compact",
            split: ui.layout == "split",
        }
    }

    pub(super) fn choose(&self, frame: &mut Frame<'_>, title: &str, picker: &Picker<'_>) {
        let (mut body, footer) = self.shell(frame, title);
        if body.height >= 2 {
            let filter = take_rows(&mut body, 1);
            self.field(
                frame,
                filter,
                &picker.filter,
                self.settings.prompt(SetupSearch),
                false,
            );
        }
        if !self.compact && body.height >= 5 {
            take_rows(&mut body, 1);
        }
        let selected = picker.choice(picker.selected);
        let detail = selected.map_or("", |choice| choice.detail.as_str());
        if self.split && body.width >= 76 && !detail.is_empty() {
            let width = body.width / 2;
            let pane = Rect::new(body.x + width, body.y, body.width - width, body.height);
            let block = Block::new()
                .borders(Borders::LEFT)
                .border_style(self.muted)
                .padding(Padding::left(2));
            let inner = block.inner(pane);
            frame.render_widget(block, pane);
            self.detail(frame, inner, detail);
            body.width = width - 1;
            self.choices(frame, body, picker);
        } else {
            let detail_rows = if detail.is_empty() {
                0
            } else {
                (body.height / 2).min(5)
            };
            let rows = body.height.saturating_sub(detail_rows);
            let used = rows.min(picker.len().max(1).try_into().unwrap_or(u16::MAX));
            let list = take_rows(&mut body, used);
            self.choices(frame, list, picker);
            if detail_rows > 0 {
                if body.height > 1 && !self.compact {
                    take_rows(&mut body, 1);
                }
                self.detail(frame, body, detail);
            }
        }
        self.hint(frame, footer, self.settings.prompt(SetupChooseHint));
    }

    fn choices(&self, frame: &mut Frame<'_>, area: Rect, picker: &Picker<'_>) {
        if area.is_empty() {
            return;
        }
        if picker.len() == 0 {
            frame.render_widget(
                Line::styled(
                    crate::safe_text(self.settings.prompt(SetupEmpty)),
                    self.muted,
                ),
                area,
            );
            return;
        }
        let visible = usize::from(area.height);
        let start = picker
            .selected
            .saturating_sub(visible / 2)
            .min(picker.len().saturating_sub(visible));
        for (y, index) in (start..picker.len()).take(visible).enumerate() {
            let choice = picker.choice(index).expect("visible choice");
            let active = index == picker.selected;
            let (marker, style) = if active {
                ("› ", BOLD)
            } else {
                ("  ", Style::new())
            };
            let marker = if area.width > 2 { marker } else { "" };
            let label = crate::safe_text(&choice.label).replace(['\n', '\t'], " ");
            let width = usize::from(area.width) - marker.width();
            let line = Line::from(vec![
                Span::styled(marker, self.accent.patch(BOLD)),
                Span::styled(clip(&label, width), style),
            ]);
            frame.render_widget(line, Rect::new(area.x, area.y + y as u16, area.width, 1));
        }
    }

    pub(super) fn text(
        &self,
        frame: &mut Frame<'_>,
        title: &str,
        default: Option<&str>,
        secret: bool,
        editor: &Edit,
    ) {
        let (mut body, footer) = self.shell(frame, title);
        let hint = match (secret, default) {
            (true, _) => crate::safe_text(self.settings.prompt(SetupMaskedHelp)),
            (false, Some(value)) => crate::safe_text(value).replace(['\n', '\t'], " "),
            (false, None) => String::new(),
        };
        let field = if body.width >= 8 && body.height >= 3 && !self.compact {
            let area = take_rows(&mut body, 3);
            let block = Block::new()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(self.accent)
                .padding(Padding::horizontal(1));
            let inner = block.inner(area);
            frame.render_widget(block, area);
            inner
        } else {
            take_rows(&mut body, 1)
        };
        self.field(frame, field, editor, &hint, secret);
        self.hint(frame, footer, self.settings.prompt(SetupTextHint));
    }

    pub(super) fn wait(
        &self,
        frame: &mut Frame<'_>,
        title: &str,
        detail: &str,
        offset: usize,
        link: Option<&str>,
        copied: Option<bool>,
    ) -> (usize, usize) {
        let (body, footer) = self.shell(frame, title);
        if body.is_empty() {
            return (0, 0);
        }
        let detail = crate::safe_text(detail).replace('\t', "    ");
        let rows: Vec<_> = detail
            .lines()
            .flat_map(|line| {
                let style = if link == Some(line.trim()) {
                    self.accent
                } else {
                    Style::new()
                };
                wrap(line, body.width)
                    .into_iter()
                    .map(move |row| row.style(style))
            })
            .collect();
        let visible = usize::from(body.height);
        let total = rows.len();
        let offset = offset.min(total.saturating_sub(visible));
        frame.render_widget(
            Paragraph::new(
                rows.into_iter()
                    .skip(offset)
                    .take(visible)
                    .collect::<Vec<_>>(),
            ),
            body,
        );
        let mut controls = Vec::new();
        if link.is_some() {
            let (prompt, style) = match copied {
                Some(true) => (SetupLinkCopied, self.accent),
                Some(false) => (SetupClipboardUnavailable, self.warning),
                None => (SetupCopyHint, self.accent.patch(BOLD)),
            };
            controls.push(Span::styled(self.settings.prompt(prompt), style));
        }
        if total > visible {
            if !controls.is_empty() {
                controls.push(Span::raw("   "));
            }
            controls.push(Span::styled("↑↓", BOLD));
        }
        let controls = Line::from(controls);
        let width = (controls.width() as u16).min(footer.width);
        let hint = Rect::new(
            footer.x,
            footer.y,
            footer.width.saturating_sub(width + 2),
            footer.height,
        );
        self.hint(frame, hint, self.settings.prompt(SetupWaitingHint));
        let controls_area = Rect::new(footer.right() - width, footer.y, width, footer.height);
        frame.render_widget(controls, controls_area);
        (visible, total)
    }

    fn field(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        editor: &Edit,
        placeholder: &str,
        secret: bool,
    ) {
        if area.is_empty() {
            return;
        }
        let width = usize::from(area.width);
        let (value, column) = editor.visible(width, secret);
        let span = if editor.value().is_empty() {
            Span::styled(clip(placeholder, width), self.muted)
        } else {
            Span::raw(value)
        };
        frame.render_widget(Line::from(span), area);
        frame.set_cursor_position((area.x + column, area.y));
    }

    fn detail(&self, frame: &mut Frame<'_>, area: Rect, detail: &str) {
        if !area.is_empty() {
            let detail = crate::safe_text(detail).replace('\t', "    ");
            frame.render_widget(
                Paragraph::new(wrap(&detail, area.width)).style(self.muted),
                area,
            );
        }
    }

    fn hint(&self, frame: &mut Frame<'_>, area: Rect, hint: &str) {
        let hint = crate::safe_text(hint).replace(['\n', '\t'], " ");
        frame.render_widget(
            Line::styled(clip(&hint, area.width.into()), self.muted),
            area,
        );
    }

    fn shell(&self, frame: &mut Frame<'_>, title: &str) -> (Rect, Rect) {
        let full = frame.area();
        let gutter = if full.width >= 60 {
            4
        } else if full.width >= 30 {
            2
        } else {
            0
        };
        let width = full.width.saturating_sub(gutter * 2).min(self.width);
        let margin = if self.compact {
            0
        } else {
            (full.height.saturating_sub(16) / 3).min(5)
        };
        let mut area = Rect::new(
            full.x + (full.width - width) / 2,
            full.y + margin,
            width,
            full.height - 2 * margin,
        );
        if area.height <= 1 || area.width == 0 {
            return (area, Rect::default());
        }
        if area.height >= 10 {
            let header = take_rows(&mut area, 1);
            frame.render_widget(
                Line::from(vec![
                    Span::styled("◇  ", self.accent),
                    Span::styled(crate::safe_text(self.settings.prompt(SetupBrand)), BOLD),
                ]),
                header,
            );
            let rule = take_rows(&mut area, 1);
            frame.render_widget(Line::styled("─".repeat(width.into()), self.muted), rule);
            if !self.compact {
                take_rows(&mut area, 1);
            }
        }
        let footer = if area.height >= 3 {
            area.height -= 1;
            Rect::new(area.x, area.bottom(), area.width, 1)
        } else {
            Rect::default()
        };
        let title = crate::safe_text(title).replace('\t', "    ");
        let heading = wrap(&title, width);
        let max_rows = area.height.saturating_sub(2).clamp(1, 4);
        let title_rows = heading.len().min(usize::from(max_rows)) as u16;
        let row = take_rows(&mut area, title_rows);
        frame.render_widget(Paragraph::new(heading).style(BOLD), row);
        if !self.compact && area.height >= 5 {
            take_rows(&mut area, 1);
        }
        (area, footer)
    }
}

fn take_rows(area: &mut Rect, height: u16) -> Rect {
    let height = height.min(area.height);
    let result = Rect::new(area.x, area.y, area.width, height);
    area.y += height;
    area.height -= height;
    result
}

fn clip(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    let marker = if width >= 4 { "…" } else { "" };
    let mut remaining = width - marker.width();
    let mut result = String::new();
    for piece in text.graphemes(true) {
        let Some(room) = remaining.checked_sub(piece.width()) else {
            break;
        };
        result.push_str(piece);
        remaining = room;
    }
    result.push_str(marker);
    result
}

fn wrap(text: &str, width: u16) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let options = textwrap::Options::new(width).break_words(false);
    let mut rows = Vec::new();
    for line in text.split('\n') {
        for part in textwrap::wrap(line, &options) {
            let mut row = String::new();
            let mut cells = 0;
            for piece in part.graphemes(true) {
                let span = piece.width();
                if cells + span > width && !row.is_empty() {
                    rows.push(Line::raw(std::mem::take(&mut row)));
                    cells = 0;
                }
                row.push_str(piece);
                cells += span;
            }
            rows.push(Line::raw(row));
        }
    }
    rows
}
