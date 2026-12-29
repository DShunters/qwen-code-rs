//! Transcript feed model and rendering for user, assistant, and tool entries.

use qwen_types::terminal::{sanitize_terminal_text, truncate_chars};
use ratatui::style::Style;

use crate::markdown::markdown_lines;
use crate::text::{StyledLine, truncate_text, wrap_line};
use crate::theme::Palette;

const MAX_TOOL_ARGS_CHARS: usize = 160;
const MAX_TOOL_RESULT_LINES: usize = 8;
const MAX_TOOL_RESULT_CHARS: usize = 4000;

/// Result attached to a tool call.
#[derive(Debug, Clone)]
pub struct ToolResultEntry {
    /// Sanitized later at render time, raw engine content is kept here.
    pub content: String,
    /// Whether the tool failed.
    pub is_error: bool,
}

/// A tool call and optional result.
#[derive(Debug, Clone)]
pub struct ToolEntry {
    /// Tool call identifier.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON arguments.
    pub arguments: String,
    /// Completed result, if any.
    pub result: Option<ToolResultEntry>,
}

/// One top-level transcript block.
#[derive(Debug, Clone)]
pub enum FeedEntry {
    /// Prompt submitted by the user.
    User(String),
    /// Streaming or completed assistant text.
    Assistant(String),
    /// Tool invocation with status and result.
    Tool(ToolEntry),
    /// Informational notice.
    Info(String),
    /// Warning notice.
    Warning(String),
    /// Error notice.
    Error(String),
}

impl FeedEntry {
    /// Creates an executing tool entry.
    pub const fn tool(id: String, name: String, arguments: String) -> Self {
        Self::Tool(ToolEntry {
            id,
            name,
            arguments,
            result: None,
        })
    }
}

/// Renders one feed entry into styled lines fitting `width` cells.
pub fn render_entry_lines(
    entry: &FeedEntry,
    width: usize,
    palette: &Palette,
    spinner_tick: u64,
) -> Vec<StyledLine> {
    match entry {
        FeedEntry::User(text) => {
            let clean = clean_text(text);
            let content_width = width.saturating_sub(3).max(1);
            let lines = wrap_plain(&clean, content_width, palette.primary_style());
            prefix_lines(">", palette.accent_style(), lines, width)
        }
        FeedEntry::Assistant(text) => {
            let content_width = width.saturating_sub(3).max(1);
            let raw_lines = markdown_lines(text, palette);
            let mut wrapped = Vec::new();
            for line in raw_lines {
                wrapped.extend(wrap_line(&line, content_width));
            }
            if wrapped.is_empty() {
                wrapped.push(StyledLine::new());
            }
            prefix_lines("▪", palette.accent_style(), wrapped, width)
        }
        FeedEntry::Info(text) => {
            let content_width = width.saturating_sub(3).max(1);
            let lines = wrap_plain(&clean_text(text), content_width, palette.primary_style());
            prefix_lines("●", palette.accent_style(), lines, width)
        }
        FeedEntry::Warning(text) => {
            let content_width = width.saturating_sub(3).max(1);
            let lines = wrap_plain(&clean_text(text), content_width, palette.warning_style());
            prefix_lines("●", palette.warning_style(), lines, width)
        }
        FeedEntry::Error(text) => {
            let content_width = width.saturating_sub(3).max(1);
            let lines = wrap_plain(&clean_text(text), content_width, palette.error_style());
            prefix_lines("x", palette.error_style(), lines, width)
        }
        FeedEntry::Tool(tool) => render_tool(tool, width, palette, spinner_tick),
    }
}

/// Renders the transient activity line shown while a turn is running.
pub fn pending_line(width: usize, palette: &Palette, spinner_tick: u64) -> StyledLine {
    let glyph = if (spinner_tick / 2).is_multiple_of(2) {
        "▫"
    } else {
        "▪"
    };
    let mut line = StyledLine::new();
    line.push(" ", palette.primary_style());
    line.push(glyph, palette.accent_style());
    line.push(" Thinking...", palette.secondary_style());
    line.truncate_end(width);
    line
}

fn clean_text(text: &str) -> String {
    sanitize_terminal_text(text).replace('\t', "    ")
}

fn wrap_plain(text: &str, width: usize, style: Style) -> Vec<StyledLine> {
    let mut lines = Vec::new();
    for raw in text.split('\n') {
        lines.extend(wrap_line(&StyledLine::plain(raw, style), width));
    }
    if lines.is_empty() {
        lines.push(StyledLine::new());
    }
    lines
}

fn prefix_lines(
    glyph: &str,
    glyph_style: Style,
    content: Vec<StyledLine>,
    width: usize,
) -> Vec<StyledLine> {
    let mut out = Vec::with_capacity(content.len());
    for (index, line) in content.into_iter().enumerate() {
        let mut rendered = StyledLine::new();
        if index == 0 {
            rendered.push(" ", Style::default());
            rendered.push(glyph, glyph_style);
            rendered.push(" ", Style::default());
        } else {
            rendered.push("   ", Style::default());
        }
        rendered.extend_line(line);
        rendered.truncate_end(width);
        out.push(rendered);
    }
    out
}

fn render_tool(
    tool: &ToolEntry,
    width: usize,
    palette: &Palette,
    spinner_tick: u64,
) -> Vec<StyledLine> {
    let content_width = width.saturating_sub(3).max(1);
    let summary = tool_summary(tool);
    let (glyph, glyph_style) = match &tool.result {
        Some(result) if result.is_error => ("x", palette.error_style()),
        Some(_) => ("▪", palette.success_style()),
        None => {
            let glyph = if (spinner_tick / 2).is_multiple_of(2) {
                "▫"
            } else {
                "▪"
            };
            (glyph, palette.warning_style())
        }
    };

    let mut title = StyledLine::new();
    title.push(" ", Style::default());
    title.push(glyph, glyph_style);
    title.push(" ", Style::default());
    title.extend_line(StyledLine::plain(summary, palette.primary_style()));
    let mut out = wrap_prefixed_title(title, content_width, width);

    if let Some(result) = &tool.result {
        let result_style = if result.is_error {
            palette.error_style()
        } else {
            palette.secondary_style()
        };
        let clean = clean_text(&result.content);
        let truncated = truncate_chars(&clean, MAX_TOOL_RESULT_CHARS);
        let mut source_lines: Vec<&str> = truncated.split('\n').collect();
        if source_lines.is_empty() {
            source_lines.push("");
        }
        let total = source_lines.len();
        let shown = total.min(MAX_TOOL_RESULT_LINES);
        let payload_width = width.saturating_sub(5).max(1);
        for line_index in 0..shown {
            let raw = source_lines.get(line_index).copied().unwrap_or("");
            let wrapped = wrap_plain(raw, payload_width, result_style);
            for (wrap_index, wrapped_line) in wrapped.into_iter().enumerate() {
                let mut line = StyledLine::new();
                if line_index == 0 && wrap_index == 0 {
                    line.push("   ", Style::default());
                    line.push("└ ", result_style);
                } else {
                    line.push("     ", Style::default());
                }
                line.extend_line(wrapped_line);
                line.truncate_end(width);
                out.push(line);
            }
        }
        if total > shown {
            let mut more = StyledLine::new();
            more.push("     ", Style::default());
            more.push(
                format!("… ({} more lines)", total - shown),
                palette.secondary_style(),
            );
            more.truncate_end(width);
            out.push(more);
        }
    }
    out
}

fn wrap_prefixed_title(title: StyledLine, content_width: usize, width: usize) -> Vec<StyledLine> {
    let last_five_style = title.spans.last().map_or_else(Style::default, |s| s.style);
    // Reserve the 3-column prefix on the first line; wrap only the content.
    let mut prefix = StyledLine::new();
    let mut content = StyledLine::new();
    if title.width() <= width {
        return vec![title];
    }
    for (index, span) in title.spans.iter().enumerate() {
        if index < 3 {
            prefix.push(span.text.clone(), span.style);
        } else {
            content.push(span.text.clone(), span.style);
        }
    }
    let wrapped = wrap_line(&content, content_width);
    let mut out = Vec::new();
    for (index, line) in wrapped.into_iter().enumerate() {
        let mut rendered = StyledLine::new();
        if index == 0 {
            rendered.extend_line(prefix.clone());
        } else {
            rendered.push("   ", Style::default());
        }
        rendered.extend_line(line);
        rendered.truncate_end(width);
        out.push(rendered);
    }
    if out.is_empty() {
        let mut line = StyledLine::new();
        line.push("   ", Style::default());
        line.push(truncate_text("", content_width), last_five_style);
        out.push(line);
    }
    out
}

fn tool_summary(tool: &ToolEntry) -> String {
    let name = truncate_chars(&sanitize_terminal_text(&tool.name), 64);
    let args = summarize_arguments(&tool.arguments);
    let summary = if args.is_empty() {
        name
    } else {
        format!("{name}({args})")
    };
    truncate_chars(&summary, MAX_TOOL_ARGS_CHARS + 64)
}

fn summarize_arguments(arguments: &str) -> String {
    let value: Option<serde_json::Value> = serde_json::from_str(arguments).ok();
    if let Some(serde_json::Value::Object(map)) = value {
        for key in [
            "path",
            "file_path",
            "absolute_path",
            "command",
            "pattern",
            "query",
            "url",
        ] {
            if let Some(found) = map.get(key).and_then(serde_json::Value::as_str) {
                return truncate_chars(&sanitize_terminal_text(found), MAX_TOOL_ARGS_CHARS);
            }
        }
        let compact = serde_json::to_string(&serde_json::Value::Object(map))
            .unwrap_or_else(|_| "{}".to_string());
        return truncate_chars(&sanitize_terminal_text(&compact), MAX_TOOL_ARGS_CHARS);
    }
    truncate_chars(&sanitize_terminal_text(arguments), MAX_TOOL_ARGS_CHARS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::display_width;
    use crate::theme::ThemeKind;

    fn palette() -> Palette {
        Palette::for_kind(ThemeKind::QwenDark)
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::plain_text).collect()
    }

    #[test]
    fn renders_feed_glyphs_and_indentation() {
        let p = palette();
        assert_eq!(
            texts(&render_entry_lines(
                &FeedEntry::User("hi".into()),
                40,
                &p,
                0
            )),
            vec![" > hi"]
        );
        assert_eq!(
            texts(&render_entry_lines(
                &FeedEntry::Assistant("hello".into()),
                40,
                &p,
                0
            )),
            vec![" ▪ hello"]
        );
        assert_eq!(
            texts(&render_entry_lines(
                &FeedEntry::Warning("careful".into()),
                40,
                &p,
                0
            )),
            vec![" ● careful"]
        );
        assert_eq!(
            texts(&render_entry_lines(
                &FeedEntry::Error("boom".into()),
                40,
                &p,
                0
            )),
            vec![" x boom"]
        );
    }

    #[test]
    fn renders_tool_execution_and_result_connector() {
        let p = palette();
        let mut tool = ToolEntry {
            id: "1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
            result: None,
        };
        let pending = texts(&render_entry_lines(
            &FeedEntry::Tool(tool.clone()),
            60,
            &p,
            0,
        ));
        assert_eq!(pending, vec![" ▫ read_file(src/main.rs)"]);
        tool.result = Some(ToolResultEntry {
            content: "line one\nline two".into(),
            is_error: false,
        });
        let done = texts(&render_entry_lines(&FeedEntry::Tool(tool), 60, &p, 0));
        assert_eq!(
            done,
            vec![
                " ▪ read_file(src/main.rs)",
                "   └ line one",
                "     line two"
            ]
        );
    }

    #[test]
    fn sanitizes_untrusted_feed_and_tool_text() {
        let p = palette();
        let lines = render_entry_lines(
            &FeedEntry::Assistant("\u{1b}[31mred\u{1b}[0m **bold**".into()),
            60,
            &p,
            0,
        );
        let joined = texts(&lines).join("\n");
        assert!(!joined.contains('\u{1b}'));
        assert!(joined.contains("red bold"));
    }

    #[test]
    fn wraps_long_feed_content() {
        let p = palette();
        let lines = render_entry_lines(
            &FeedEntry::Assistant("one two three four".into()),
            10,
            &p,
            0,
        );
        assert!(lines.len() > 1);
        assert!(
            lines
                .iter()
                .all(|line| display_width(&line.plain_text()) <= 10)
        );
    }

    #[test]
    fn pending_line_uses_pulse() {
        let p = palette();
        assert!(pending_line(40, &p, 0).plain_text().starts_with(" ▫"));
        assert!(pending_line(40, &p, 2).plain_text().starts_with(" ▪"));
    }
}
