//! Safe, lightweight Markdown rendering for model and tool output.
//!
//! All input is passed through `sanitize_terminal_text` before parsing, and
//! styles come exclusively from the trusted theme palette.

use qwen_types::terminal::sanitize_terminal_text;
use ratatui::style::{Modifier, Style};

use crate::text::StyledLine;
use crate::theme::Palette;

/// Converts sanitized Markdown text into unstyled-width styled lines.
pub fn markdown_lines(input: &str, palette: &Palette) -> Vec<StyledLine> {
    let clean = sanitize_terminal_text(input).replace('\t', "    ");
    let mut lines = Vec::new();
    let mut in_code = false;
    for raw_line in clean.split('\n') {
        let trimmed_start = raw_line.trim_start();
        if trimmed_start.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            let style = Style::new()
                .fg(palette.text_response)
                .bg(palette.background_message);
            lines.push(StyledLine::plain(format!("  {raw_line}"), style));
            continue;
        }
        lines.push(render_markdown_line(raw_line, palette));
    }
    if lines.is_empty() {
        lines.push(StyledLine::new());
    }
    lines
}

fn render_markdown_line(raw_line: &str, palette: &Palette) -> StyledLine {
    let trimmed = raw_line.trim_start();
    let indent_len = raw_line.len() - trimmed.len();
    let indent = " ".repeat(indent_len);

    if let Some(rest) = heading_content(trimmed) {
        let mut line = StyledLine::new();
        let style = Style::new()
            .fg(palette.text_primary)
            .bg(palette.background_primary)
            .add_modifier(Modifier::BOLD);
        line.push(indent, palette.primary_style());
        if !rest.is_empty() {
            line.extend_line(parse_inline(rest, palette, style));
        }
        return line;
    }

    if is_horizontal_rule(trimmed) {
        return StyledLine::plain(format!("{indent}────────────"), palette.secondary_style());
    }

    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("+ "))
    {
        let mut line = StyledLine::new();
        line.push(indent, palette.primary_style());
        line.push("• ", palette.accent_style());
        line.extend_line(parse_inline(rest, palette, palette.response_style()));
        return line;
    }

    if let Some(rest) = trimmed.strip_prefix("> ") {
        let mut line = StyledLine::new();
        line.push(indent, palette.primary_style());
        line.push("│ ", palette.secondary_style());
        line.extend_line(parse_inline(rest, palette, palette.secondary_style()));
        return line;
    }

    let mut line = StyledLine::new();
    if !indent.is_empty() {
        line.push(indent, palette.primary_style());
    }
    line.extend_line(parse_inline(trimmed, palette, palette.response_style()));
    line
}

fn heading_content(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.chars().take_while(|ch| *ch == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    rest.strip_prefix(' ')
        .or_else(|| rest.is_empty().then_some(rest))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|ch| !ch.is_whitespace()).collect();
    compact.len() >= 3
        && (compact.chars().all(|ch| ch == '-')
            || compact.chars().all(|ch| ch == '*')
            || compact.chars().all(|ch| ch == '_'))
}

fn parse_inline(input: &str, palette: &Palette, base: Style) -> StyledLine {
    let chars: Vec<char> = input.chars().collect();
    let mut line = StyledLine::new();
    let mut buffer = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut code = false;
    let mut i = 0;

    let flush =
        |line: &mut StyledLine, buffer: &mut String, bold: bool, italic: bool, code: bool| {
            if buffer.is_empty() {
                return;
            }
            let mut style = if code {
                Style::new()
                    .fg(palette.text_accent)
                    .bg(palette.background_message)
            } else {
                base
            };
            if bold && !code {
                style = style.add_modifier(Modifier::BOLD);
            }
            if italic && !code {
                style = style.add_modifier(Modifier::ITALIC);
            }
            line.push(std::mem::take(buffer), style);
        };

    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\'
            && i + 1 < chars.len()
            && matches!(chars[i + 1], '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')')
        {
            buffer.push(chars[i + 1]);
            i += 2;
            continue;
        }
        if ch == '`' {
            flush(&mut line, &mut buffer, bold, italic, code);
            code = !code;
            i += 1;
            continue;
        }
        if !code && ch == '*' {
            let double = chars.get(i + 1) == Some(&'*');
            flush(&mut line, &mut buffer, bold, italic, code);
            if double {
                bold = !bold;
                i += 2;
            } else {
                italic = !italic;
                i += 1;
            }
            continue;
        }
        if !code
            && ch == '['
            && let Some((label, url, consumed)) = parse_link(&chars, i)
        {
            flush(&mut line, &mut buffer, bold, italic, code);
            let link_style = Style::new()
                .fg(palette.text_link)
                .bg(palette.background_primary);
            let same_target = url == label;
            line.push(label, link_style);
            if !same_target {
                line.push(format!(" ({url})"), palette.secondary_style());
            }
            i += consumed;
            continue;
        }
        buffer.push(ch);
        i += 1;
    }
    flush(&mut line, &mut buffer, bold, italic, code);
    if line.is_blank() && input.is_empty() {
        return line;
    }
    line
}

fn parse_link(chars: &[char], start: usize) -> Option<(String, String, usize)> {
    let mut idx = start + 1;
    let mut label = String::new();
    while idx < chars.len() && chars[idx] != ']' {
        if chars[idx] == '\n' {
            return None;
        }
        label.push(chars[idx]);
        idx += 1;
    }
    if idx >= chars.len() || chars.get(idx + 1) != Some(&'(') {
        return None;
    }
    idx += 2;
    let mut url = String::new();
    while idx < chars.len() && chars[idx] != ')' {
        if chars[idx] == '\n' {
            return None;
        }
        url.push(chars[idx]);
        idx += 1;
    }
    if idx >= chars.len() {
        return None;
    }
    Some((label, url, idx + 1 - start))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::wrap_line;
    use crate::theme::ThemeKind;

    fn palette() -> Palette {
        Palette::for_kind(ThemeKind::QwenDark)
    }

    fn texts(lines: &[StyledLine]) -> Vec<String> {
        lines.iter().map(StyledLine::plain_text).collect()
    }

    #[test]
    fn sanitizes_escape_sequences_before_styling() {
        let lines = markdown_lines("\u{1b}[31m**red**\u{1b}[0m", &palette());
        let joined = texts(&lines).join("\n");
        assert!(!joined.contains('\u{1b}'));
        assert_eq!(joined, "red");
    }

    #[test]
    fn renders_markdown_structures() {
        let lines = markdown_lines(
            "# Title\n\n- item with `code`\n> quote\n```\nlet x = 1;\n```",
            &palette(),
        );
        assert_eq!(
            texts(&lines),
            vec!["Title", "", "• item with code", "│ quote", "  let x = 1;"]
        );
    }

    #[test]
    fn strips_markers_and_keeps_trusted_styles() {
        let lines = markdown_lines("**bold** and *italic* and [x](https://a)", &palette());
        assert_eq!(texts(&lines), vec!["bold and italic and x (https://a)"]);
        assert!(
            lines[0]
                .spans
                .iter()
                .any(|span| span.text == "bold" && span.style.add_modifier == Modifier::BOLD)
        );
    }

    #[test]
    fn markdown_lines_can_be_wrapped() {
        let lines = markdown_lines("one two three four", &palette());
        let wrapped = wrap_line(&lines[0], 8);
        assert_eq!(texts(&wrapped), vec!["one two", "three", "four"]);
    }
}
