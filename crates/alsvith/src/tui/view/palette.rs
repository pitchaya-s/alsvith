use std::env;

use alsvith_local::config::{Theme, presentation::StyleSpec};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Clone, Copy, Default, Hash)]
pub(in crate::tui) struct Palette {
    colors: ColorDepth,
    pub(super) accent: Color,
    pub(super) muted: Color,
    warning: Color,
    pub(super) success: Color,
    pub(super) danger: Color,
    composer_background: Color,
    composer_foreground: Color,
    panel_background: Color,
    pub(super) panel_foreground: Color,
    selection_background: Color,
    selection_foreground: Color,
    diff_added_background: Color,
    diff_removed_background: Color,
}

#[derive(Clone, Copy, Default, Hash)]
enum ColorDepth {
    #[default]
    Mono,
    Ansi,
    Indexed,
    Rgb,
}

impl ColorDepth {
    fn adapt(self, color: Color, fallback: Color) -> Color {
        match (self, color) {
            (Self::Mono, _) => Color::Reset,
            (Self::Indexed, Color::Rgb(r, g, b)) => indexed_rgb([r, g, b]),
            (Self::Ansi, Color::Rgb(..) | Color::Indexed(_)) => fallback,
            (_, color) => color,
        }
    }
}

fn indexed_rgb(rgb: [u8; 3]) -> Color {
    const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
    let cube = rgb.map(|channel| {
        LEVELS
            .iter()
            .enumerate()
            .min_by_key(|(_, level)| channel.abs_diff(**level))
            .map_or(0, |(index, _)| index as u8)
    });
    let cube_rgb = cube.map(|index| LEVELS[usize::from(index)]);
    let distance = |color: [u8; 3]| {
        rgb.into_iter()
            .zip(color)
            .map(|(a, b)| u32::from(a.abs_diff(b)).pow(2))
            .sum::<u32>()
    };
    let mean = rgb.into_iter().map(u16::from).sum::<u16>() / 3;
    let gray = (mean.saturating_sub(3) / 10).min(23) as u8;
    if distance([8 + 10 * gray; 3]) < distance(cube_rgb) {
        Color::Indexed(232 + gray)
    } else {
        let [r, g, b] = cube;
        Color::Indexed(16 + 36 * r + 6 * g + b)
    }
}

impl Palette {
    pub(in crate::tui) fn new(name: &str, theme: Option<&Theme>) -> Self {
        if name == "mono"
            || env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty())
            || env::var("TERM").is_ok_and(|value| value == "dumb")
        {
            return Self::default();
        }
        let colors = if env::var("COLORTERM")
            .is_ok_and(|value| matches!(value.as_str(), "truecolor" | "24bit"))
        {
            ColorDepth::Rgb
        } else if env::var("TERM").is_ok_and(|value| value.contains("256color")) {
            ColorDepth::Indexed
        } else {
            ColorDepth::Ansi
        };
        let color = |name: Option<&str>, fallback: Color| {
            let chosen = name.and_then(|name| name.parse().ok()).unwrap_or(fallback);
            colors.adapt(chosen, fallback)
        };
        let surface = theme.and_then(|theme| theme.composer_background.as_deref());
        let surface_text = theme.and_then(|theme| theme.composer_foreground.as_deref());
        let composer_background =
            surface.map_or(Color::Reset, |name| color(Some(name), Color::Black));
        let composer_foreground =
            surface_text.map_or(Color::Reset, |name| color(Some(name), Color::White));
        let optional_color = |name: Option<&str>, inherited: Color, ansi: Color| {
            let parsed = match name {
                Some("default") => Some(Color::Reset),
                Some(name) => name.parse().ok(),
                None => None,
            };
            parsed.map_or(inherited, |color| colors.adapt(color, ansi))
        };
        Self {
            colors,
            accent: color(theme.and_then(|theme| theme.accent.as_deref()), Color::Cyan),
            muted: color(theme.and_then(|theme| theme.muted.as_deref()), Color::Reset),
            warning: color(
                theme.and_then(|theme| theme.warning.as_deref()),
                Color::Yellow,
            ),
            success: color(
                theme.and_then(|theme| theme.success.as_deref()),
                Color::Green,
            ),
            danger: color(
                theme.and_then(|theme| theme.danger.as_deref()),
                Color::LightRed,
            ),
            composer_background,
            composer_foreground,
            panel_background: optional_color(
                theme.and_then(|theme| theme.panel_background.as_deref()),
                composer_background,
                Color::Reset,
            ),
            panel_foreground: optional_color(
                theme.and_then(|theme| theme.panel_foreground.as_deref()),
                composer_foreground,
                Color::Reset,
            ),
            selection_background: optional_color(
                theme.and_then(|theme| theme.selection_background.as_deref()),
                composer_background,
                Color::DarkGray,
            ),
            selection_foreground: optional_color(
                theme.and_then(|theme| theme.selection_foreground.as_deref()),
                composer_foreground,
                Color::White,
            ),
            diff_added_background: color(
                theme.and_then(|theme| theme.diff_added_background.as_deref()),
                Color::Reset,
            ),
            diff_removed_background: color(
                theme.and_then(|theme| theme.diff_removed_background.as_deref()),
                Color::Reset,
            ),
        }
    }

    pub(super) fn style(self, spec: &StyleSpec) -> Style {
        let mut style = Style::default();
        if let Some(color) = spec.foreground.as_deref() {
            style = style.fg(self.resolve(color));
        }
        if let Some(color) = spec.background.as_deref() {
            style = style.bg(self.resolve(color));
        }
        for (enabled, modifier) in [
            (spec.bold, Modifier::BOLD),
            (spec.italic, Modifier::ITALIC),
            (spec.underline, Modifier::UNDERLINED),
            (spec.dim, Modifier::DIM),
            (spec.strikethrough, Modifier::CROSSED_OUT),
            (spec.reverse, Modifier::REVERSED),
        ] {
            match enabled {
                Some(true) => style = style.add_modifier(modifier),
                Some(false) => style = style.remove_modifier(modifier),
                None => {}
            }
        }
        style
    }

    fn resolve(self, name: &str) -> Color {
        let color = match name {
            "accent" => self.accent,
            "muted" => self.muted,
            "warning" => self.warning,
            "success" => self.success,
            "danger" => self.danger,
            "surface" => self.composer_background,
            "surface_text" => self.composer_foreground,
            "panel" => self.panel_background,
            "panel_text" => self.panel_foreground,
            "selection" => self.selection_background,
            "selection_text" => self.selection_foreground,
            "default" => Color::Reset,
            name => name.parse().unwrap_or(Color::Reset),
        };
        self.colors.adapt(color, Color::Reset)
    }

    pub(in crate::tui) fn heading(self) -> Style {
        Style::new().fg(self.accent).add_modifier(Modifier::BOLD)
    }

    pub(in crate::tui) fn selection(self) -> Style {
        if self.selection_background != Color::Reset {
            Style::new()
                .bg(self.selection_background)
                .fg(self.selection_foreground)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        }
    }

    pub(in crate::tui) fn quiet(self) -> Style {
        Style::new().fg(self.muted)
    }

    pub(in crate::tui) fn alert(self) -> Style {
        Style::new().fg(self.warning).add_modifier(Modifier::BOLD)
    }

    pub(super) fn error(self) -> Style {
        Style::new().fg(self.danger).add_modifier(Modifier::BOLD)
    }

    pub(super) fn has_composer_surface(self) -> bool {
        self.composer_background != Color::Reset
    }

    pub(in crate::tui) fn composer(self) -> Style {
        Style::new()
            .bg(self.composer_background)
            .fg(self.composer_foreground)
    }

    pub(super) fn has_panel_surface(self) -> bool {
        self.panel_background != Color::Reset
    }

    pub(super) fn panel(self) -> Style {
        Style::new()
            .bg(self.panel_background)
            .fg(self.panel_foreground)
    }

    pub(super) fn change_background(self, sign: char) -> Option<Color> {
        let color = match sign {
            '+' => self.diff_added_background,
            '-' => self.diff_removed_background,
            _ => return None,
        };
        (color != Color::Reset).then_some(color)
    }

    pub(super) fn paint_change(
        self,
        mut row: Line<'static>,
        width: usize,
        sign: char,
    ) -> Line<'static> {
        if let Some(color) = self.change_background(sign) {
            row.spans
                .push(Span::raw(" ".repeat(width.saturating_sub(row.width()))));
            row.style = row.style.bg(color);
        }
        row
    }

    pub(super) fn rule(self, width: usize) -> Span<'static> {
        let glyph = if matches!(self.colors, ColorDepth::Mono) {
            "-"
        } else {
            "─"
        };
        Span::styled(
            glyph.repeat(width),
            self.quiet().add_modifier(Modifier::DIM),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_theme_preserves_dark_surfaces_and_colored_accents() {
        assert_eq!(indexed_rgb([32, 43, 56]), Color::Indexed(236));
        assert_eq!(indexed_rgb([134, 212, 194]), Color::Indexed(115));
    }
}
