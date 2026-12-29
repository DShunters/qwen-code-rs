//! Qwen Code semantic themes and gradient sampling.

use ratatui::style::{Color, Modifier, Style};

/// Built-in theme selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeKind {
    /// Qwen Dark.
    #[default]
    QwenDark,
    /// Qwen Light.
    QwenLight,
}

impl ThemeKind {
    /// Parses a settings or command-line theme name.
    pub fn parse(value: Option<&str>) -> Self {
        let normalized = value
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .replace(['_', ' '], "-");
        match normalized.as_str() {
            "light" | "qwen-light" | "qwenlight" => Self::QwenLight,
            _ => Self::QwenDark,
        }
    }

    /// Human-readable theme name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::QwenDark => "Qwen Dark",
            Self::QwenLight => "Qwen Light",
        }
    }

    /// Returns the other built-in theme.
    #[must_use]
    pub const fn toggled(self) -> Self {
        match self {
            Self::QwenDark => Self::QwenLight,
            Self::QwenLight => Self::QwenDark,
        }
    }
}

const fn rgb(hex: u32) -> Color {
    Color::Rgb(
        ((hex >> 16) & 0xff) as u8,
        ((hex >> 8) & 0xff) as u8,
        (hex & 0xff) as u8,
    )
}

/// Resolved semantic palette used by the renderer.
#[derive(Debug, Clone, Copy)]
pub struct Palette {
    /// Theme identity.
    pub kind: ThemeKind,
    /// Main screen background.
    pub background_primary: Color,
    /// Message/code surface background.
    pub background_message: Color,
    /// Primary text.
    pub text_primary: Color,
    /// Secondary text.
    pub text_secondary: Color,
    /// Accent text.
    pub text_accent: Color,
    /// Assistant response text.
    pub text_response: Color,
    /// Link text.
    pub text_link: Color,
    /// Default border.
    pub border_default: Color,
    /// Input frame border.
    pub border_input: Color,
    /// Focus color.
    pub focus: Color,
    /// Focus background.
    pub focus_background: Color,
    /// Logo gradient stops.
    pub gradient: [Color; 3],
    /// Success status.
    pub status_success: Color,
    /// Warning status.
    pub status_warning: Color,
    /// Error status.
    pub status_error: Color,
    /// UI symbol color.
    pub ui_symbol: Color,
    /// Selection color.
    pub selection: Color,
}

impl Palette {
    /// Returns the palette for a theme kind.
    pub const fn for_kind(kind: ThemeKind) -> Self {
        match kind {
            ThemeKind::QwenDark => Self {
                kind,
                background_primary: rgb(0x001E_1E2E),
                background_message: rgb(0x0018_1825),
                text_primary: rgb(0x00BF_BDB6),
                text_secondary: rgb(0x006C_7086),
                text_accent: rgb(0x00CB_A6F7),
                text_response: rgb(0x00CD_D6F4),
                text_link: rgb(0x0089_B4FA),
                border_default: rgb(0x006C_7086),
                border_input: rgb(0x0031_3244),
                focus: rgb(0x00CB_A6F7),
                focus_background: rgb(0x0035_2A46),
                gradient: [rgb(0x0047_96E4), rgb(0x0084_7ACE), rgb(0x00C3_677F)],
                status_success: rgb(0x00A6_E3A1),
                status_warning: rgb(0x00F9_E2AF),
                status_error: rgb(0x00F3_8BA8),
                ui_symbol: rgb(0x0089_DCEB),
                selection: rgb(0x0089_B4FA),
            },
            ThemeKind::QwenLight => Self {
                kind,
                background_primary: rgb(0x00FA_FAFA),
                background_message: rgb(0x00F0_F1F3),
                text_primary: rgb(0x005C_6166),
                text_secondary: rgb(0x0097_A0B0),
                text_accent: rgb(0x008B_5CF6),
                text_response: rgb(0x005C_6166),
                text_link: rgb(0x003B_82F6),
                border_default: rgb(0x0097_A0B0),
                border_input: rgb(0x00E4_E4E4),
                focus: rgb(0x008B_5CF6),
                focus_background: rgb(0x00ED_E9FE),
                gradient: [rgb(0x0047_96E4), rgb(0x0084_7ACE), rgb(0x00C3_677F)],
                status_success: rgb(0x003C_A84B),
                status_warning: rgb(0x00D5_A40A),
                status_error: rgb(0x00DD_4C4C),
                ui_symbol: rgb(0x0097_A0B0),
                selection: rgb(0x0047_96E4),
            },
        }
    }

    /// Base screen style.
    pub const fn base_style(self) -> Style {
        Style::new()
            .fg(self.text_primary)
            .bg(self.background_primary)
    }

    /// Primary text on screen background.
    pub const fn primary_style(self) -> Style {
        Style::new()
            .fg(self.text_primary)
            .bg(self.background_primary)
    }

    /// Secondary text on screen background.
    pub const fn secondary_style(self) -> Style {
        Style::new()
            .fg(self.text_secondary)
            .bg(self.background_primary)
    }

    /// Accent text on screen background.
    pub const fn accent_style(self) -> Style {
        Style::new()
            .fg(self.text_accent)
            .bg(self.background_primary)
    }

    /// Response text on screen background.
    pub const fn response_style(self) -> Style {
        Style::new()
            .fg(self.text_response)
            .bg(self.background_primary)
    }

    /// Success style.
    pub const fn success_style(self) -> Style {
        Style::new()
            .fg(self.status_success)
            .bg(self.background_primary)
    }

    /// Warning color style on screen background.
    pub const fn warning_style(self) -> Style {
        Style::new()
            .fg(self.status_warning)
            .bg(self.background_primary)
    }

    /// Error style.
    pub const fn error_style(self) -> Style {
        Style::new()
            .fg(self.status_error)
            .bg(self.background_primary)
    }

    /// Style for a whole-screen fill.
    pub const fn fill_style(self) -> Style {
        Style::new()
            .fg(self.text_primary)
            .bg(self.background_primary)
    }

    /// Bold variant of a style.
    pub const fn bold(style: Style) -> Style {
        style.add_modifier(Modifier::BOLD)
    }

    /// Samples the logo gradient at a display column.
    pub fn gradient_at(self, column: usize, width: usize) -> Color {
        let stops = self.gradient;
        if width <= 1 {
            return stops[0];
        }
        let last = stops.len() - 1;
        let column = column.min(width - 1);
        let scaled = column * last * 1000 / (width - 1);
        let segment = scaled / 1000;
        let fraction = (scaled % 1000) as u32;
        let from = stops[segment.min(last)];
        let to = stops[(segment + 1).min(last)];
        lerp_color(from, to, fraction)
    }
}

const fn component(color: Color) -> (u8, u8, u8) {
    match color {
        Color::Rgb(r, g, b) => (r, g, b),
        _ => (0, 0, 0),
    }
}

const fn lerp_channel(from: u8, to: u8, fraction: u32) -> u8 {
    let from = from as u32;
    let to = to as u32;
    ((from * (1000 - fraction) + to * fraction) / 1000) as u8
}

const fn lerp_color(from: Color, to: Color, fraction: u32) -> Color {
    let (fr, fg, fb) = component(from);
    let (tr, tg, tb) = component(to);
    Color::Rgb(
        lerp_channel(fr, tr, fraction),
        lerp_channel(fg, tg, fraction),
        lerp_channel(fb, tb, fraction),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_theme_names() {
        assert_eq!(ThemeKind::parse(None), ThemeKind::QwenDark);
        assert_eq!(ThemeKind::parse(Some("Qwen Light")), ThemeKind::QwenLight);
        assert_eq!(ThemeKind::parse(Some("dark")), ThemeKind::QwenDark);
        assert_eq!(ThemeKind::QwenDark.toggled(), ThemeKind::QwenLight);
    }

    #[test]
    fn palettes_match_qwen_tokens() {
        let dark = Palette::for_kind(ThemeKind::QwenDark);
        assert_eq!(dark.background_primary, Color::Rgb(0x1E, 0x1E, 0x2E));
        assert_eq!(dark.text_accent, Color::Rgb(0xCB, 0xA6, 0xF7));
        let light = Palette::for_kind(ThemeKind::QwenLight);
        assert_eq!(light.background_primary, Color::Rgb(0xFA, 0xFA, 0xFA));
        assert_eq!(light.status_success, Color::Rgb(0x3C, 0xA8, 0x4B));
    }

    #[test]
    fn gradient_samples_endpoints_and_midpoint() {
        let dark = Palette::for_kind(ThemeKind::QwenDark);
        assert_eq!(dark.gradient_at(0, 37), dark.gradient[0]);
        assert_eq!(dark.gradient_at(36, 37), dark.gradient[2]);
        let middle = dark.gradient_at(18, 37);
        assert!(matches!(middle, Color::Rgb(_, _, _)));
    }
}
