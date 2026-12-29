//! Qwen Code logo, welcome header, and startup tips.

use std::path::Path;

use qwen_types::paths::home_dir;
use qwen_types::terminal::sanitize_terminal_text;
use ratatui::style::{Modifier, Style};

use crate::text::{StyledLine, truncate_text};
use crate::theme::Palette;

/// Exact 37-column Qwen Code logo from `packages/cli/src/brand.ts`.
pub const QWEN_CODE_LOGO: &str = "\
 ▄▄▄▄▄▄  ▄▄     ▄▄ ▄▄▄▄▄▄▄ ▄▄▄    ▄▄
██╔═══██╗██║    ██║██╔════╝████╗  ██║
██║   ██║██║ █╗ ██║█████╗  ██╔██╗ ██║
██║▄▄ ██║██║███╗██║██╔══╝  ██║╚██╗██║
╚██████╔╝╚███╔███╔╝███████╗██║ ╚████║
 ╚══▀▀═╝  ╚══╝╚══╝ ╚══════╝╚═╝  ╚═══╝";

/// Logo display width in cells.
pub const LOGO_WIDTH: usize = 37;

const TIPS: [&str; 4] = [
    "1. Use QWEN.md files to customize interactions",
    "2. /help for more information",
    "3. Ask coding questions, edit code or run commands",
    "4. Be specific for the best results",
];

/// Tildeifies a workspace path against the current home directory.
pub fn tildeify_path(path: &Path) -> String {
    let raw = path.display().to_string();
    let Some(home) = home_dir() else {
        return raw;
    };
    let Some(rest) = path.strip_prefix(&home).ok() else {
        return raw;
    };
    if rest.as_os_str().is_empty() {
        "~".to_string()
    } else {
        format!("~/{}", rest.display())
    }
}

/// Builds the welcome header lines for the given terminal width.
///
/// The returned lines include the top and bottom margin rows and never exceed
/// `width` display cells.
pub fn welcome_lines(
    width: usize,
    palette: &Palette,
    version: &str,
    model: &str,
    workspace: &Path,
) -> Vec<StyledLine> {
    let mut out = vec![StyledLine::new()];
    if width == 0 {
        out.push(StyledLine::new());
        return out;
    }

    let show_logo = width >= 85;
    let show_border = width >= 24;
    let show_tips = width >= 40;
    let card_x = if show_logo { 1 + LOGO_WIDTH + 2 } else { 1 };
    let max_card = if show_logo {
        width.saturating_sub(card_x + 1)
    } else {
        width.saturating_sub(2)
    };
    let card_width = max_card.min(60);
    let content_width = if show_border {
        card_width.saturating_sub(4)
    } else {
        card_width
    };

    if card_width > 0 && content_width > 0 {
        let border_style = Style::new()
            .fg(palette.border_default)
            .bg(palette.background_primary);
        let model_text = if model.trim().is_empty() {
            "—".to_string()
        } else {
            sanitize_terminal_text(model)
        };
        let workspace_text = sanitize_terminal_text(&tildeify_path(workspace));
        let version_text = sanitize_terminal_text(version);

        let title_style = palette.accent_style().add_modifier(Modifier::BOLD);
        let mut title = StyledLine::new();
        title.push(">_ Qwen Code", title_style);
        title.push(format!(" (v{version_text})"), palette.secondary_style());
        title.truncate_end(content_width);

        let mut model_line = StyledLine::plain(
            format!(
                "{} (/model to change)",
                crate::text::truncate_text(&model_text, 80)
            ),
            palette.secondary_style(),
        );
        model_line.truncate_end(content_width);
        let mut workspace_line = StyledLine::plain(workspace_text, palette.secondary_style());
        workspace_line.truncate_end(content_width);
        let card_content = vec![title, StyledLine::new(), model_line, workspace_line];

        let card_rows = if show_border {
            let mut rows = Vec::with_capacity(card_content.len() + 2);
            let mut top = StyledLine::new();
            top.push("╭", border_style);
            top.push("─".repeat(card_width.saturating_sub(2)), border_style);
            top.push("╮", border_style);
            rows.push(top);
            for mut content in card_content {
                content.pad_to(content_width, palette.secondary_style());
                let mut row = StyledLine::new();
                row.push("│ ", border_style);
                row.extend_line(content);
                row.push(" │", border_style);
                rows.push(row);
            }
            let mut bottom = StyledLine::new();
            bottom.push("╰", border_style);
            bottom.push("─".repeat(card_width.saturating_sub(2)), border_style);
            bottom.push("╯", border_style);
            rows.push(bottom);
            rows
        } else {
            card_content
                .into_iter()
                .map(|mut content| {
                    content.pad_to(content_width, palette.secondary_style());
                    content
                })
                .collect()
        };

        let logo_row_count = if show_logo {
            QWEN_CODE_LOGO.lines().count()
        } else {
            0
        };
        let total_rows = card_rows.len().max(logo_row_count);
        let logo_lines: Vec<&str> = QWEN_CODE_LOGO.lines().collect();
        for row_index in 0..total_rows {
            let mut row = StyledLine::new();
            row.push(" ", palette.primary_style());
            if show_logo && let Some(logo_line) = logo_lines.get(row_index) {
                for (col, ch) in logo_line.chars().enumerate() {
                    let style = Style::new()
                        .fg(palette.gradient_at(col, LOGO_WIDTH))
                        .bg(palette.background_primary);
                    row.push(ch.to_string(), style);
                }
            }
            let used = row.width();
            if used < card_x {
                row.push(" ".repeat(card_x - used), palette.primary_style());
            }
            if let Some(card_line) = card_rows.get(row_index) {
                row.extend_line(card_line.clone());
            }
            row.truncate_end(width);
            out.push(row);
        }
    }

    if show_tips {
        out.push(StyledLine::new());
        let title_style = palette.primary_style().add_modifier(Modifier::BOLD);
        out.push(StyledLine::plain(
            truncate_text("Tips for getting started", width.saturating_sub(2)),
            title_style,
        ));
        for tip in TIPS {
            let text = truncate_text(tip, width.saturating_sub(2));
            out.push(StyledLine::plain(text, palette.secondary_style()));
        }
    }

    out.push(StyledLine::new());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    fn palette() -> Palette {
        Palette::for_kind(ThemeKind::QwenDark)
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::plain_text).collect()
    }

    #[test]
    fn logo_matches_reference_dimensions() {
        assert_eq!(LOGO_WIDTH, 37);
        let lines: Vec<&str> = QWEN_CODE_LOGO.lines().collect();
        assert_eq!(lines.len(), 6);
        assert!(lines.iter().all(|line| line.chars().count() <= LOGO_WIDTH));
    }

    #[test]
    fn wide_header_shows_logo_card_and_tips() {
        let lines = welcome_lines(
            120,
            &palette(),
            "2.0.0",
            "qwen-code-model",
            Path::new("/tmp/project"),
        );
        let joined = texts(&lines).join("\n");
        assert!(joined.contains("██╔═══██╗"));
        assert!(joined.contains(">_ Qwen Code (v2.0.0)"));
        assert!(joined.contains("qwen-code-model (/model to change)"));
        assert!(joined.contains("/tmp/project"));
        assert!(joined.contains("Tips for getting started"));
    }

    #[test]
    fn medium_header_border_without_logo_and_narrow_header_clips() {
        let medium = texts(&welcome_lines(
            60,
            &palette(),
            "2.0.0",
            "model",
            Path::new("/tmp/project"),
        ))
        .join("\n");
        assert!(!medium.contains("██╔"));
        assert!(medium.contains(">_ Qwen Code (v2.0.0)"));
        assert!(medium.contains("Tips for getting started"));

        let narrow = texts(&welcome_lines(
            20,
            &palette(),
            "2.0.0",
            "model",
            Path::new("/tmp/project"),
        ))
        .join("\n");
        assert!(!narrow.contains("╭"));
        assert!(!narrow.contains("Tips"));
        assert!(narrow.contains('…'));
    }

    #[test]
    fn logo_uses_gradient_endpoints() {
        let lines = welcome_lines(120, &palette(), "1.0.0", "m", Path::new("/w"));
        let logo_line = lines
            .iter()
            .find(|line| line.plain_text().contains("▄▄▄▄"))
            .expect("logo row");
        assert!(
            logo_line
                .spans
                .iter()
                .flat_map(|span| {
                    span.text
                        .chars()
                        .map(move |_| span.style.fg)
                        .collect::<Vec<_>>()
                })
                .any(|color| color == Some(palette().gradient[0]))
        );
    }
}
