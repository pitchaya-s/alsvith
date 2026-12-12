use std::collections::BTreeMap;

use alsvith_local::{
    config::KeyBinding,
    store::{ConversationPreview, ConversationTarget},
    workspace::{RestorePreview, RestoreTarget, checkpoints::CheckpointPreview},
};
use alsvith_protocol::{Effect, ProposedReview, RememberApproval};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::Clear,
};
use unicode_width::UnicodeWidthStr;

use crate::review_text;

use super::{
    Palette, draw_lines,
    edit_diff::EditDiff,
    format::{clipped, literal_rows, wrapped},
    inspection::{action_hint, preview_rows, scroll_hint, scroll_lines},
    key_legend,
};

const MIN_WIDTH: u16 = 42;
pub(super) const MIN_HEIGHT: u16 = 12;

/// Whether the terminal can show the focused review with approval controls.
pub(crate) fn review_fits(width: u16, height: u16) -> bool {
    width >= MIN_WIDTH && height >= MIN_HEIGHT
}

#[derive(Clone, Copy)]
pub(in crate::tui) enum ReviewContent<'a> {
    Tool(&'a ProposedReview),
    Restore(&'a RestorePreview),
    Checkpoint(&'a CheckpointPreview),
    Conversation(&'a ConversationPreview),
}

pub(super) struct Preview<'a> {
    pub content: ReviewContent<'a>,
    pub origin: Option<&'a str>,
    pub remember: Option<RememberApproval>,
    pub deciding: bool,
    pub scroll: usize,
}

pub(super) fn render(
    frame: &mut Frame<'_>,
    area: Rect,
    preview: Preview<'_>,
    bindings: &BTreeMap<String, KeyBinding>,
    palette: Palette,
) -> Option<usize> {
    let Preview {
        content,
        origin,
        remember,
        deciding,
        scroll,
    } = preview;
    frame.render_widget(Clear, area);
    let restoring = matches!(
        content,
        ReviewContent::Restore(_) | ReviewContent::Checkpoint(_)
    );
    let redoing = matches!(content, ReviewContent::Restore(restore)
        if matches!(restore.target, RestoreTarget::Redo { .. }));
    let conversation = match content {
        ReviewContent::Restore(restore) => restore.conversation.as_ref(),
        _ => None,
    };
    let (heading, target, effect, body, offer) = match content {
        ReviewContent::Tool(request) => {
            let heading = if remember.is_some() {
                "Save approval"
            } else {
                "Review pending"
            };
            (
                format!("{heading} | {}", single_line(&request.tool)),
                single_line(&request.plan.target),
                Some(&request.plan.effect),
                request.plan.preview.as_str(),
                request.remember.as_ref(),
            )
        }
        ReviewContent::Restore(restore) => (
            match restore.target {
                RestoreTarget::Edit { .. } => "Restore saved edit".into(),
                RestoreTarget::Before {
                    before,
                    conversation: true,
                } => {
                    format!("Rewind conversation and workspace before turn {before}")
                }
                RestoreTarget::Before { before, .. } => {
                    format!("Rewind workspace before turn {before}")
                }
                RestoreTarget::Redo { .. } if conversation.is_some() => {
                    "Restore conversation and workspace".into()
                }
                RestoreTarget::Redo { .. } => "Redo workspace rewind".into(),
            },
            single_line(&restore.workspace.to_string_lossy()),
            Some(&Effect::WorkspaceEdit),
            restore.diff.as_str(),
            None,
        ),
        ReviewContent::Checkpoint(restore) => (
            format!(
                "Restore checkpoint | {}",
                single_line(&restore.checkpoint.name)
            ),
            single_line(&restore.checkpoint.workspace.to_string_lossy()),
            Some(&Effect::WorkspaceEdit),
            restore.diff.as_str(),
            None,
        ),
        ReviewContent::Conversation(view) => (
            match view.target {
                ConversationTarget::Before { .. } => "Rewind conversation".into(),
                ConversationTarget::Saved { .. } => "Restore conversation view".into(),
            },
            single_line(&view.label),
            None,
            view.last_prompt
                .as_ref()
                .map_or("Start of the conversation", |last| last.prompt.as_str()),
            None,
        ),
    };
    let edit =
        if matches!(content, ReviewContent::Tool(_)) && effect == Some(&Effect::WorkspaceEdit) {
            EditDiff::parse(body)
        } else {
            None
        };
    let approve_label = if remember.is_some() {
        "save"
    } else if redoing {
        "redo"
    } else if restoring {
        "restore"
    } else if effect.is_none() {
        "switch history"
    } else if effect == Some(&Effect::WorkspaceEdit) {
        "apply"
    } else {
        "approve"
    };
    let approve = action_hint(bindings, "review.approve", approve_label);
    let decline = action_hint(bindings, "review.decline", "decline");
    let back = action_hint(bindings, "view.dismiss", "back");
    if !review_fits(area.width, area.height) {
        if restoring && deciding {
            draw_lines(
                frame,
                area,
                vec![Line::styled(
                    clipped("Restoring files · Ctrl+C cancel", usize::from(area.width)),
                    palette.alert(),
                )],
            );
            return None;
        }
        let keys = [decline, back]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("  ");
        let subject =
            origin.map_or_else(|| target.clone(), |origin| format!("{origin} · {target}"));
        let title = if restoring || effect.is_none() {
            heading.as_str()
        } else {
            "Review pending"
        };
        resize_message(
            frame,
            area,
            title,
            &subject,
            &keys,
            approve.is_some(),
            palette,
        );
        return None;
    }
    let card = area;
    let horizontal = u16::from(palette.has_panel_surface() && area.width >= MIN_WIDTH + 4) * 2;
    let vertical = u16::from(palette.has_panel_surface() && (edit.is_some() || area.height >= 16));
    let area = Rect::new(
        area.x + horizontal,
        area.y + vertical,
        area.width - 2 * horizontal,
        area.height - 2 * vertical,
    );
    let width = usize::from(area.width);

    let (scope, consequence) = match effect {
        None => (
            "Conversation | Local history",
            "Saves the current view in the timeline. Future replies use the selected history.",
        ),
        Some(Effect::LocalCompute) => (
            "Local tool",
            "Runs inside Alsvith. Nothing outside the conversation changes.",
        ),
        Some(Effect::OperatorInput) => ("Question", "Opens a form for the operator."),
        Some(Effect::WorkspaceEdit) if conversation.is_some() => (
            "Conversation and workspace | Local disk",
            "Updates the reviewed files and selects the conversation view shown below.",
        ),
        Some(Effect::WorkspaceEdit) => (
            "Workspace edit | Local disk",
            if matches!(content, ReviewContent::Checkpoint(_)) {
                "Keeps a recovery checkpoint for the paths changed by this restore."
            } else if redoing {
                "Reapplies the file versions saved before the rewind."
            } else if restoring {
                "Restores the original file versions shown below."
            } else {
                "Applies only to the reviewed file version."
            },
        ),
        Some(Effect::WorkspaceRead) => (
            "Workspace read | Local disk",
            "The selected model may receive the retrieved workspace data.",
        ),
        Some(Effect::PublicFetch) => (
            "Public fetch | External site",
            "The destination receives the address or search query shown here.",
        ),
        Some(Effect::Process) => (
            "Contained process | Local",
            "Runs the reviewed command in the workspace copy.",
        ),
        Some(Effect::Integration) => ("Integration", "Runs the reviewed integration action."),
        Some(Effect::AgentDelegation) => ("Agent", "Starts a scoped child session for this task."),
    };
    let target_rows = literal_rows(&format!("Target: {target}"), width);
    let mut lines = Vec::new();
    let edit_title = if remember.is_some() {
        "Save approval"
    } else {
        "Review edit"
    };
    let inline_target = edit.is_some() && edit_title.width() + 3 + target.width() <= width;
    let mut header = if inline_target {
        vec![Line::from(vec![
            Span::styled(edit_title, palette.alert()),
            Span::styled(" | ", palette.quiet()),
            Span::styled(target.clone(), palette.heading()),
        ])]
    } else {
        let heading = if edit.is_some() { edit_title } else { &heading };
        vec![Line::styled(clipped(heading, width), palette.alert())]
    };
    if let Some(origin) = origin {
        header.push(Line::styled(clipped(origin, width), palette.quiet()));
    }
    if !inline_target {
        if target_rows.len() <= 3 {
            header.extend(target_rows.into_iter().map(Line::raw));
        } else {
            header.push(Line::raw(clipped(&format!("Target: {target}"), width)));
            lines.extend(target_rows.into_iter().map(Line::raw));
            lines.push(Line::default());
        }
    }
    if let Some(remember) = remember {
        header.extend(
            wrapped(
                &format!(
                    "{} seconds in this {}",
                    remember.seconds,
                    remember.scope.label()
                ),
                width,
            )
            .into_iter()
            .map(|line| line.style(palette.alert())),
        );
        if let Some(offer) = offer {
            lines.extend(
                literal_rows(&single_line(&offer.summary), width)
                    .into_iter()
                    .map(Line::raw),
            );
            lines.push(Line::default());
        }
    } else if edit.is_some() {
        header.push(Line::from(vec![
            Span::styled("Apply once", palette.alert()),
            Span::styled(" · Reviewed file version", palette.quiet()),
        ]));
    } else {
        header.push(Line::from(vec![
            Span::raw(format!("{scope} | ")),
            Span::styled("Approve once", palette.alert()),
        ]));
    }
    if edit.is_none() || remember.is_some() {
        header.extend(
            wrapped(consequence, width)
                .into_iter()
                .map(|line| line.style(palette.quiet())),
        );
    }

    let diff = effect == Some(&Effect::WorkspaceEdit);
    if let Some(history) = conversation {
        let label = format!("Conversation · {}", single_line(&history.label));
        lines.extend(literal_rows(&label, width).into_iter().map(Line::raw));
        lines.push(Line::default());
    }
    if let Some(edit) = &edit {
        lines.extend(edit.rows(width, palette, false, None));
    } else {
        let preview = review_text(body);
        let escaped_preview = preview != body || preview.contains('\t');
        let preview = if escaped_preview {
            escaped(body)
        } else {
            preview
        };
        for line in preview.split_terminator('\n') {
            lines.extend(preview_rows(line, width, diff.then_some(palette)));
        }
        if escaped_preview {
            lines.push(Line::default());
            lines.extend(wrapped(
                "Backslashes, tabs, and controls are escaped in this preview.",
                width,
            ));
        }
    }

    if lines.is_empty() {
        lines.push(Line::styled("No preview text", palette.quiet()));
    }
    let recovery_files = match content {
        ReviewContent::Tool(_) | ReviewContent::Conversation(_) => &[][..],
        ReviewContent::Restore(restore) => restore.recovery_files.as_slice(),
        ReviewContent::Checkpoint(restore) => restore.recovery_files.as_slice(),
    };
    if !recovery_files.is_empty() {
        lines.push(Line::default());
        lines.push(Line::styled("Retained recovery files", palette.quiet()));
        for path in recovery_files {
            lines.extend(
                literal_rows(&single_line(&path.to_string_lossy()), width)
                    .into_iter()
                    .map(Line::raw),
            );
        }
    }
    let remember_hint = if remember.is_none() && offer.is_some() {
        action_hint(bindings, "review.remember", "remember")
    } else {
        None
    };
    let join = |controls: &[Option<&str>]| {
        controls
            .iter()
            .flatten()
            .copied()
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let decisions = [approve.as_deref(), decline.as_deref(), back.as_deref()];
    let keys = if deciding {
        let label = if restoring {
            "Restoring files · Ctrl+C cancel"
        } else if effect.is_none() {
            "Updating conversation history"
        } else {
            "Recording decision"
        };
        vec![key_legend(label, width, true, palette)]
    } else {
        let all = join(&[
            decisions[0],
            remember_hint.as_deref(),
            decisions[1],
            decisions[2],
        ]);
        let decision_legend = |labels: &str| {
            let mut line = key_legend(labels, width, approve.is_some(), palette);
            if approve.is_some()
                && let Some(key) = line.spans.first_mut()
            {
                key.style = key.style.add_modifier(Modifier::REVERSED);
            }
            line
        };
        match remember_hint {
            Some(hint) if all.len() > width => vec![
                key_legend(&hint, width, false, palette),
                decision_legend(&join(&decisions)),
            ],
            _ => vec![decision_legend(&all)],
        }
    };
    let gap = u16::from(area.height >= 14 || edit.is_some());
    let preview_rows = area
        .height
        .saturating_sub(header.len() as u16 + gap + keys.len() as u16 + 1);
    let [scope_area, _, preview, scroll_area, actions, _] = Layout::vertical([
        Constraint::Length(header.len() as u16),
        Constraint::Length(gap),
        if edit.is_some() {
            Constraint::Length(lines.len().min(usize::from(preview_rows)) as u16)
        } else {
            Constraint::Min(1)
        },
        Constraint::Length(1),
        Constraint::Length(keys.len() as u16),
        if edit.is_some() {
            Constraint::Min(0)
        } else {
            Constraint::Length(0)
        },
    ])
    .areas(area);
    frame.buffer_mut().set_style(
        Rect {
            height: actions.bottom().saturating_sub(card.y) + vertical,
            ..card
        },
        palette.panel(),
    );
    let height = usize::from(preview.height);
    let scroll = scroll.min(lines.len().saturating_sub(height));
    if lines.len() > height {
        let range = format!("{}-{}/{}", scroll + 1, scroll + height, lines.len());
        let label = match scroll_hint(bindings) {
            Some(shortcut) => format!("{shortcut} {range}"),
            None => range,
        };
        draw_lines(
            frame,
            scroll_area,
            vec![Line::styled(label, palette.quiet())],
        );
    }
    draw_lines(frame, scope_area, header);
    draw_lines(frame, preview, scroll_lines(lines, scroll, height));
    draw_lines(frame, actions, keys);
    Some(scroll)
}

fn resize_message(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    target: &str,
    hints: &str,
    approval_bound: bool,
    palette: Palette,
) {
    let width = usize::from(area.width);
    let height = usize::from(area.height);
    let keys = if hints.is_empty() {
        Vec::new()
    } else {
        wrapped(hints, width)
    };
    let key_rows = keys
        .len()
        .min(if height > 1 { (height / 2).max(1) } else { 0 });
    let mut lines = if height.saturating_sub(key_rows) >= 3 {
        let purpose = if approval_bound {
            "approve"
        } else {
            "view the proposal"
        };
        let resize = format!("Resize to {MIN_WIDTH}x{MIN_HEIGHT} to {purpose}.");
        let mut lines = vec![Line::styled(clipped(title, width), palette.alert())];
        let resize = wrapped(&resize, width);
        let target_rows = height.saturating_sub(1 + key_rows + resize.len()).max(1);
        let mut target = literal_rows(&format!("Target: {target}"), width);
        if target.len() > target_rows {
            target.truncate(target_rows);
            if width >= 4
                && let Some(last) = target.last_mut()
            {
                *last = format!("{}...", clipped(last, width - 3));
            }
        }
        lines.extend(target.into_iter().map(Line::raw));
        lines.extend(resize.into_iter().take(height - key_rows - lines.len()));
        lines
    } else {
        vec![Line::styled(
            clipped(&format!("Pending: {target}"), width),
            palette.alert(),
        )]
    };
    lines.resize(height - key_rows, Line::default());
    lines.extend(keys.into_iter().take(key_rows));
    draw_lines(frame, area, lines);
}

// Keep control characters inspectable and distinguish literal tabs from spaces.
fn escaped(text: &str) -> String {
    review_text(&text.replace('\\', "\\\\")).replace('\t', "\\t")
}

fn single_line(value: &str) -> String {
    let escaped = escaped(value).replace('\n', "\\n");
    if escaped == value {
        escaped
    } else {
        format!("\"{}\"", escaped.replace('"', "\\\""))
    }
}
