//! Default status line: model, context bar, workspace, and change counts.

use std::path::Path;

use qwen_types::terminal::sanitize_terminal_text;

use crate::branding::tildeify_path;
use crate::text::{StyledLine, display_width, truncate_text};
use crate::theme::Palette;

const SEPARATOR: &str = " · ";
const SEPARATOR_WIDTH: usize = 3;
const CONTEXT_BAR_WIDTH: usize = 10;
const WARNING_THRESHOLD: u64 = 70;
const ERROR_THRESHOLD: u64 = 90;

/// Values rendered in the status line.
#[derive(Debug, Clone, Copy)]
pub struct StatusInfo<'a> {
    /// Active model name.
    pub model: &'a str,
    /// Workspace directory.
    pub workspace: &'a Path,
    /// Approximate tokens currently in context.
    pub context_used: u64,
    /// Context window size; zero hides the context segment.
    pub context_window: u64,
    /// Lines added during the session.
    pub lines_added: u64,
    /// Lines removed during the session.
    pub lines_removed: u64,
}

struct Segment {
    line: StyledLine,
    width: usize,
    mandatory: bool,
}

/// Builds the status line content for `width` terminal columns.
///
/// The returned line does not include the outer horizontal padding; callers
/// draw it at column 1 with a maximum width of `width - 2`.
pub fn status_line(width: usize, palette: &Palette, info: &StatusInfo<'_>) -> Option<StyledLine> {
    if width < 4 {
        return None;
    }
    let available = width.saturating_sub(2);
    let clean_model = sanitize_terminal_text(if info.model.trim().is_empty() {
        "—"
    } else {
        info.model
    });
    let model_text = format_model_segment(&clean_model, available.max(1));
    let model_line = StyledLine::plain(model_text, palette.secondary_style());
    let model_width = model_line.width();
    let mut segments = vec![Segment {
        line: model_line,
        width: model_width,
        mandatory: true,
    }];

    if info.context_window > 0 {
        let percentage = context_percentage(info.context_used, info.context_window);
        let filled = ((percentage as usize) * CONTEXT_BAR_WIDTH + 50) / 100;
        let filled = filled.min(CONTEXT_BAR_WIDTH);
        let empty = CONTEXT_BAR_WIDTH - filled;
        let text = format!(
            "ctx {}{} {percentage}%",
            "▓".repeat(filled),
            "░".repeat(empty)
        );
        let style = if percentage >= ERROR_THRESHOLD {
            palette.error_style()
        } else if percentage >= WARNING_THRESHOLD {
            palette.warning_style()
        } else {
            palette.secondary_style()
        };
        let line = StyledLine::plain(text, style);
        let width = line.width();
        segments.push(Segment {
            line,
            width,
            mandatory: false,
        });
    }

    let changes_width = if info.lines_added > 0 || info.lines_removed > 0 {
        format!("+{} -{}", info.lines_added, info.lines_removed)
            .chars()
            .count()
    } else {
        0
    };
    let changes_reserve = if changes_width > 0 {
        SEPARATOR_WIDTH + changes_width
    } else {
        0
    };
    let workspace_max = available
        .saturating_sub(model_width + SEPARATOR_WIDTH + changes_reserve)
        .max(10);
    let workspace_text = shorten_workspace(
        &sanitize_terminal_text(&tildeify_path(info.workspace)),
        workspace_max,
    );
    let workspace_line = StyledLine::plain(workspace_text, palette.secondary_style());
    let workspace_width = workspace_line.width();
    segments.push(Segment {
        line: workspace_line,
        width: workspace_width,
        mandatory: false,
    });

    if changes_width > 0 {
        let mut line = StyledLine::new();
        line.push(format!("+{}", info.lines_added), palette.success_style());
        line.push(" ", palette.secondary_style());
        line.push(format!("-{}", info.lines_removed), palette.error_style());
        segments.push(Segment {
            line,
            width: changes_width,
            mandatory: false,
        });
    }

    let mut included: Vec<&Segment> = Vec::new();
    let mut used = 0;
    for segment in &segments {
        let gap = if included.is_empty() {
            0
        } else {
            SEPARATOR_WIDTH
        };
        if segment.mandatory || used + gap + segment.width <= available {
            included.push(segment);
            used += gap + segment.width;
        }
    }
    if included.is_empty() {
        return None;
    }

    let separator = palette.secondary_style();
    let mut out = StyledLine::new();
    for (index, segment) in included.into_iter().enumerate() {
        if index > 0 {
            out.push(SEPARATOR, separator);
        }
        out.extend_line(segment.line.clone());
    }
    out.truncate_end(available);
    Some(out)
}

fn format_model_segment(model: &str, available: usize) -> String {
    let suffix = " Model";
    let suffix_width = display_width(suffix);
    let full_width = display_width(model) + suffix_width;
    if full_width <= available {
        return format!("{model}{suffix}");
    }
    if available > suffix_width + 1 {
        let model_width = available - suffix_width;
        return format!("{}{suffix}", truncate_text(model, model_width));
    }
    truncate_text(&format!("{model}{suffix}"), available)
}

fn context_percentage(used: u64, window: u64) -> u64 {
    if window == 0 {
        return 0;
    }
    ((u128::from(used) * 100 + u128::from(window) / 2) / u128::from(window)) as u64
}

fn shorten_workspace(text: &str, max_width: usize) -> String {
    if display_width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty()
        && display_width(&format!("…{}", chars.iter().collect::<String>())) > max_width
    {
        chars.remove(0);
    }
    format!("…{}", chars.iter().collect::<String>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;

    fn palette() -> Palette {
        Palette::for_kind(ThemeKind::QwenDark)
    }

    fn info<'a>(model: &'a str, workspace: &'a Path) -> StatusInfo<'a> {
        StatusInfo {
            model,
            workspace,
            context_used: 50,
            context_window: 100,
            lines_added: 0,
            lines_removed: 0,
        }
    }

    #[test]
    fn renders_model_context_workspace_and_changes() {
        let p = palette();
        let line = status_line(
            120,
            &p,
            &StatusInfo {
                model: "qwen-plus",
                workspace: Path::new("/work/project"),
                context_used: 45,
                context_window: 100,
                lines_added: 12,
                lines_removed: 3,
            },
        )
        .expect("status line");
        let text = line.plain_text();
        assert!(text.starts_with("qwen-plus Model · ctx "));
        assert!(text.contains("% · /work/project · "));
        assert!(text.contains("+12 -3"));
    }

    #[test]
    fn context_bar_fills_ten_cells_and_changes_color() {
        let p = palette();
        let line = status_line(
            120,
            &p,
            &StatusInfo {
                model: "m",
                workspace: Path::new("/w"),
                context_used: 95,
                context_window: 100,
                lines_added: 0,
                lines_removed: 0,
            },
        )
        .expect("status line");
        let text = line.plain_text();
        assert!(text.contains("ctx ▓▓▓▓▓▓▓▓▓▓ 95%") || text.contains("ctx ▓▓▓▓▓▓▓▓▓▓ 95%"));
        let ctx_span = line
            .spans
            .iter()
            .find(|span| span.text.contains("ctx"))
            .expect("context span");
        assert_eq!(ctx_span.style.fg, Some(p.status_error));
    }

    #[test]
    fn drops_optional_segments_when_narrow() {
        let p = palette();
        let line = status_line(
            20,
            &p,
            &info("very-long-model-name", Path::new("/work/project")),
        )
        .expect("status line");
        let text = line.plain_text();
        assert!(text.contains("Model"));
        assert!(!text.contains("ctx"));
        assert!(!text.contains("/work/project"));
    }

    #[test]
    fn warning_threshold_uses_warning_color() {
        let p = palette();
        let line = status_line(
            120,
            &p,
            &StatusInfo {
                model: "m",
                workspace: Path::new("/w"),
                context_used: 75,
                context_window: 100,
                lines_added: 0,
                lines_removed: 0,
            },
        )
        .expect("status line");
        let ctx_span = line
            .spans
            .iter()
            .find(|span| span.text.contains("ctx"))
            .expect("context span");
        assert_eq!(ctx_span.style.fg, Some(p.status_warning));
    }
}
