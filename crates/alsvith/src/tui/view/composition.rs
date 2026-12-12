use alsvith_local::config::presentation::{Component, Condition, Slot, Template, TextStyle, Token};
use ratatui::{Frame, layout::Rect, text::Line};
use unicode_width::UnicodeWidthStr;

use super::{
    CommandShortcut, Palette, View, chrome, clipped, compact_fields, draw_lines, inline, inset,
    key_legend, status_rows, welcome, wrapped,
};

pub(super) struct Composition {
    order: Vec<Slot>,
    chrome: [Vec<Line<'static>>; Slot::COUNT],
    shortcuts: Vec<CommandShortcut>,
}

impl Composition {
    pub(super) fn new(
        area: Rect,
        values: &ChromeValues<'_, '_>,
        palette: Palette,
        transcript_reserve: u16,
        welcome: Option<&[&str]>,
        layout: &str,
    ) -> Self {
        let view = values.view;
        let presentation = &view.settings.presentation;
        let mut order = presentation.slots.clone();
        let compact = matches!(layout, "compact" | "transcript")
            || presentation.density == alsvith_local::config::presentation::Density::Compact;
        if matches!(layout, "focus" | "transcript") {
            order.retain(|slot| *slot != Slot::Header);
        }
        if layout == "focus"
            && view.editor_focused
            && !view.info.busy
            && view.transcript.tail()
            && view.submap.is_none()
            && view.suggestions.is_none()
            && view.panel_switch.is_none()
            && !view.needs_attention()
        {
            order.retain(|slot| *slot != Slot::Hints);
        }
        let mut chrome_rows: [_; Slot::COUNT] = std::array::from_fn(|_| Vec::new());
        let width = usize::from(area.width);
        if order.contains(&Slot::Header) {
            let panel = if welcome.is_some() {
                "welcome"
            } else {
                "header"
            };
            chrome_rows[Slot::Header.index()] = values.panel_rows(panel, &[], width, palette);
            if !compact
                && (welcome.is_some()
                    || (area.height >= 12
                        && order
                            .windows(2)
                            .any(|slots| slots == [Slot::Header, Slot::Transcript])))
                && !chrome_rows[Slot::Header.index()].is_empty()
            {
                chrome_rows[Slot::Header.index()].push(Line::default());
            }
        }
        if order.contains(&Slot::Status) && area.height >= 5 {
            chrome_rows[Slot::Status.index()] =
                values.status_rows(width, palette, welcome.is_some());
        }
        let review_hint = view.needs_attention() && view.conversation_focused();
        let show_hints = order.contains(&Slot::Hints);
        if review_hint {
            if !show_hints {
                order.push(Slot::Hints);
            }
            let hints = chrome(view.hints);
            let hints = if show_hints && area.height >= 7 {
                hints.as_str()
            } else {
                hints.split(" | ").next().unwrap_or_default()
            };
            chrome_rows[Slot::Hints.index()].push(key_legend(hints, width, true, palette));
        } else if show_hints && area.height >= 7 && !view.hints.is_empty() {
            chrome_rows[Slot::Hints.index()].push(key_legend(
                &chrome(view.hints),
                width,
                false,
                palette,
            ));
        }
        let mut shortcuts = Vec::new();
        if let Some(commands) = welcome
            && show_hints
            && view.suggestions.is_none()
        {
            let (rows, targets) =
                welcome::shortcuts(commands, area, &presentation.welcome, palette, compact);
            chrome_rows[Slot::Hints.index()].splice(0..0, rows);
            shortcuts = targets;
            if !compact && area.height >= 20 && !shortcuts.is_empty() {
                let rows = &mut chrome_rows[Slot::Hints.index()];
                rows.insert(0, Line::default());
                if rows.len() > 3 && !view.hints.is_empty() {
                    rows.insert(rows.len() - 1, Line::default());
                }
                for target in &mut shortcuts {
                    target.area.y += 1;
                }
            }
        }

        let suggestion_room = u16::from(view.suggestions.is_some());
        let mut budget = area
            .height
            .saturating_sub(transcript_reserve + 1 + suggestion_room);
        let priorities = if review_hint {
            [Slot::Hints, Slot::Status, Slot::Header]
        } else {
            [Slot::Status, Slot::Hints, Slot::Header]
        };
        for slot in priorities {
            let rows = &mut chrome_rows[slot.index()];
            rows.truncate(usize::from(budget));
            budget -= rows.len() as u16;
        }
        Self {
            order,
            chrome: chrome_rows,
            shortcuts,
        }
    }

    pub(super) fn available(&self, area: Rect) -> u16 {
        area.height
            - self
                .chrome
                .iter()
                .map(|rows| rows.len() as u16)
                .sum::<u16>()
    }

    pub(super) fn areas(
        &self,
        area: Rect,
        composer_height: u16,
        welcome_transcript: Option<u16>,
    ) -> [Rect; Slot::COUNT] {
        let remaining = self.available(area) - composer_height;
        let transcript_height = welcome_transcript.unwrap_or(remaining);
        let mut regions = [Rect::default(); Slot::COUNT];
        let mut y = area.y + (remaining - transcript_height) / 2;
        for &slot in &self.order {
            let height = match slot {
                Slot::Transcript => transcript_height,
                Slot::Composer => composer_height,
                _ => self.chrome[slot.index()].len() as u16,
            };
            regions[slot.index()] = Rect::new(area.x, y, area.width, height);
            y = y.saturating_add(height);
        }
        regions
    }

    pub(super) fn draw(
        self,
        frame: &mut Frame<'_>,
        regions: &[Rect; Slot::COUNT],
        gutter: u16,
    ) -> Vec<CommandShortcut> {
        for (region, rows) in regions.iter().zip(self.chrome) {
            if !rows.is_empty() {
                draw_lines(frame, inset(*region, gutter), rows);
            }
        }
        let hints = regions[Slot::Hints.index()];
        self.shortcuts
            .into_iter()
            .filter(|shortcut| shortcut.area.y < hints.height)
            .map(|mut shortcut| {
                shortcut.area.x += hints.x + gutter;
                shortcut.area.y += hints.y;
                shortcut
            })
            .collect()
    }
}

pub(super) struct ChromeValues<'a, 'view> {
    view: &'a View<'view>,
    height: u16,
    attachment_count: String,
    metadata: String,
    status: [String; 3],
}

impl<'a, 'view> ChromeValues<'a, 'view> {
    pub(super) fn new(view: &'a View<'view>, height: u16) -> Self {
        Self {
            view,
            height,
            attachment_count: view.attachments.len().to_string(),
            metadata: chrome(view.metadata),
            status: view.status.each_ref().map(|part| chrome(part)),
        }
    }

    pub(super) fn render(&self, template: &Template) -> String {
        inline(&template.render(|token| self.value(token), |when| self.test(when)))
    }

    pub(super) fn panel_rows(
        &self,
        panel: &str,
        components: &[String],
        width: usize,
        palette: Palette,
    ) -> Vec<Line<'static>> {
        if width == 0 {
            return Vec::new();
        }
        let presentation = &self.view.settings.presentation;
        match panel {
            "status" => self.status_rows(width, palette, false),
            "hints" => {
                let hints = chrome(self.view.hints);
                if hints.is_empty() {
                    Vec::new()
                } else {
                    vec![key_legend(
                        &hints,
                        width,
                        self.view.needs_attention(),
                        palette,
                    )]
                }
            }
            _ => {
                let names = match panel {
                    "header" => &presentation.header,
                    "welcome" => &presentation.welcome.header,
                    _ => components,
                };
                names
                    .iter()
                    .filter_map(|name| {
                        let component = presentation.components.get(name)?;
                        let value = self.text(component)?;
                        let style = match component.style {
                            TextStyle::Muted => palette.quiet(),
                            TextStyle::Heading => palette.heading(),
                        };
                        Some(Line::styled(compact_fields(&value, width), style))
                    })
                    .collect()
            }
        }
    }

    pub(super) fn inspector(
        &self,
        frame: &mut Frame<'_>,
        area: Rect,
        palette: Palette,
    ) -> Vec<(Rect, alsvith_protocol::TaskTarget)> {
        let width = usize::from(area.width);
        let info = &self.view.info;
        let components = &self.view.settings.presentation.inspector;
        let mut rows = self.panel_rows("inspector", components, width, palette);
        let height = usize::from(area.height);
        let mut targets = Vec::new();
        if let Some(index) = rows
            .iter()
            .enumerate()
            .skip(1)
            .find_map(|(index, row)| (row.style == palette.heading()).then_some(index))
            && rows.len() < height
        {
            rows.insert(index, Line::default());
        }
        if !info.active.is_empty() {
            let heading = format!(
                "Active  {}{}",
                info.active.len(),
                info.tasks_key
                    .as_ref()
                    .map(|key| format!("   {key} tasks"))
                    .unwrap_or_default()
            );
            rows.truncate(height.saturating_sub(4));
            if !rows.is_empty() {
                rows.push(Line::default());
            }
            rows.push(Line::styled(clipped(&heading, width), palette.heading()));
            let available = height.saturating_sub(rows.len());
            let total = info.active.len();
            let visible = if total <= available / 2 {
                total
            } else {
                available.saturating_sub(1) / 2
            };
            for task in info.active.iter().take(visible) {
                let action = task.target.filter(|_| self.view.settings.mouse);
                if let Some(target) = action {
                    targets.push((
                        Rect::new(area.x, area.y + rows.len() as u16, area.width, 2),
                        target,
                    ));
                }
                rows.push(Line::styled(
                    clipped(&inline(&task.label), width),
                    if action.is_some() {
                        palette.heading()
                    } else {
                        Default::default()
                    },
                ));
                rows.push(Line::styled(
                    clipped(&inline(&task.detail), width),
                    if task.needs_attention {
                        palette.alert()
                    } else {
                        palette.quiet()
                    },
                ));
            }
            if visible < total {
                rows.push(Line::styled(
                    clipped(&format!("+{} more", total - visible), width),
                    palette.quiet(),
                ));
            }
        }
        draw_lines(frame, area, rows);
        targets
    }

    fn status_rows(&self, width: usize, palette: Palette, welcome: bool) -> Vec<Line<'static>> {
        let presentation = &self.view.settings.presentation;
        let status = &presentation.status;
        let groups = [&status.left, &status.center, &status.right].map(|names| {
            names
                .iter()
                .filter_map(|name| self.text(presentation.components.get(name)?))
                .collect::<Vec<_>>()
                .join(" | ")
        });
        if welcome && groups[1].width() > width / 2 {
            let [left, notice, right] = groups;
            let mut rows: Vec<_> = wrapped(&notice, width)
                .into_iter()
                .take(2)
                .map(|line| line.style(palette.heading()))
                .collect();
            rows.extend(status_rows(
                [left, String::new(), right],
                width,
                true,
                palette,
            ));
            rows
        } else {
            status_rows(groups, width, self.height >= 10, palette)
        }
    }

    fn text(&self, component: &Component) -> Option<String> {
        if self.height < component.min_height || component.when.is_some_and(|when| !self.test(when))
        {
            return None;
        }
        let value = self.render(&component.text);
        (!value.trim().is_empty()).then_some(value)
    }

    fn value(&self, token: Token) -> &str {
        match token {
            Token::Workspace => &self.view.info.workspace,
            Token::Agent => &self.view.info.agent,
            Token::Model => &self.view.info.model,
            Token::Policy => &self.view.info.policy,
            Token::Context => &self.view.info.context,
            Token::Tokens => &self.view.info.tokens,
            Token::Cost => &self.view.info.cost,
            Token::Latency => &self.view.info.latency,
            Token::Display => &self.view.info.display,
            Token::Title => self.view.title,
            Token::Metadata => &self.metadata,
            Token::StatusLeft => &self.status[0],
            Token::StatusCenter => &self.status[1],
            Token::StatusRight => &self.status[2],
            Token::AttachmentCount => &self.attachment_count,
            Token::Mode if !self.view.conversation_focused() => "Panel",
            Token::Mode if self.view.submap.is_some() => self.view.submap.unwrap_or_default(),
            Token::Mode if !self.view.editor_focused => "Transcript",
            Token::Mode if self.view.editor.normal => "Normal",
            Token::Mode => "Insert",
            _ => "",
        }
    }

    fn test(&self, condition: Condition) -> bool {
        match condition {
            Condition::HasRequest => !self.view.info.tokens.is_empty(),
            Condition::HasContext => !self.view.info.context.is_empty(),
            Condition::HasCost => !self.view.info.cost.is_empty(),
            Condition::HasDisplay => !self.view.info.display.is_empty(),
            Condition::HasMetadata => !self.metadata.trim().is_empty(),
            Condition::HasAttachments => !self.view.attachments.is_empty(),
            Condition::HasStatusLeft => !self.status[0].trim().is_empty(),
            Condition::HasStatusCenter => !self.status[1].trim().is_empty(),
            Condition::HasStatusRight => !self.status[2].trim().is_empty(),
            Condition::EditorFocused => {
                self.view.conversation_focused() && self.view.editor_focused
            }
            Condition::TranscriptFocused => {
                self.view.conversation_focused() && !self.view.editor_focused
            }
            Condition::Streaming => {
                !self.view.stream.is_empty()
                    || (self.view.settings.presentation.reasoning.enabled
                        && !self.view.reasoning_stream.is_empty())
            }
            Condition::ReviewPending => self.view.review_pending,
            Condition::QuestionPending => self.view.question_pending,
            _ => false,
        }
    }
}
