use alsvith_core::Status;
use alsvith_local::config::presentation::{Condition, Presentation, Token};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::{Palette, clipped, inline};
use crate::tui::entry::{Tool, status_name};

pub(super) struct ToolView<'a> {
    pub label: &'a str,
    pub tool: &'a Tool,
    pub applied_edit: bool,
}

impl ToolView<'_> {
    pub(super) fn heading(
        &self,
        presentation: &Presentation,
        width: usize,
        palette: Palette,
    ) -> Line<'static> {
        let status = if self.applied_edit {
            "applied"
        } else {
            status_name(self.tool.status)
        };
        let source = self.tool.source.as_deref().unwrap_or("");
        let renderer = presentation.renderers.get(self.label);
        let label = renderer
            .and_then(|item| item.label.as_deref())
            .unwrap_or(self.label);
        let title = renderer
            .and_then(|item| item.title.as_ref())
            .unwrap_or(&presentation.tool_title);
        let title = inline(&title.render(
            |token| match token {
                Token::ToolLabel => label,
                Token::ToolName => self.label,
                Token::ToolSource => source,
                Token::ToolStatus => status,
                _ => "",
            },
            |condition| match condition {
                Condition::ToolHasSource => !source.trim().is_empty(),
                Condition::ToolExpanded => self.tool.expanded,
                _ => false,
            },
        ));
        let title = if title.trim().is_empty() {
            inline(label)
        } else {
            title
        };
        let identity = super::format::disclosure(presentation, self.tool.expanded, &title);
        let status_width = status.width() + 3;
        let mut spans = Vec::new();
        if width > status_width {
            spans.push(Span::styled(
                clipped(&identity, width - status_width),
                palette.quiet(),
            ));
            spans.push(Span::raw(" | "));
        }
        let style = match self.tool.status {
            Status::Completed => ratatui::style::Style::new().fg(palette.success),
            Status::Failed | Status::Invalid => palette.error(),
            Status::Denied | Status::Uncertain => palette.alert(),
        };
        spans.push(Span::styled(clipped(status, width), style));
        Line::from(spans)
    }
}
