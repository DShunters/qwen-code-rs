//! Sanitization of untrusted text before terminal rendering or logging.

const BIDI_CONTROLS: &[char] = &[
    '\u{200E}', '\u{200F}', '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}',
    '\u{2067}', '\u{2068}', '\u{2069}',
];

/// Strips ANSI escape sequences, control characters, and bidi overrides from
/// untrusted text while preserving printable Unicode, newlines, and tabs.
pub fn sanitize_terminal_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => skip_escape_sequence(&mut chars),
            '\n' | '\t' => out.push(ch),
            '\r' => {
                // Normalize CRLF/CR to LF; avoids overwriting rendered lines.
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push('\n');
            }
            '\u{0080}'..='\u{009f}'
            | '\u{0000}'..='\u{0008}'
            | '\u{000b}'..='\u{000c}'
            | '\u{000e}'..='\u{001f}'
            | '\u{007f}' => {}
            '\u{2028}' | '\u{2029}' => out.push('\n'),
            c if BIDI_CONTROLS.contains(&c) => {}
            c => out.push(c),
        }
    }
    out
}

type PeekableChars<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn skip_escape_sequence(chars: &mut PeekableChars<'_>) {
    match chars.next() {
        Some('[') => {
            // CSI: parameters/intermediates followed by a final byte 0x40..0x7E.
            for c in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    break;
                }
            }
        }
        Some(']' | 'P' | '^' | '_' | 'X') => {
            // OSC/DCS/PM/APC/SOS: terminated by BEL or ST (ESC \).
            let mut previous_esc = false;
            for c in chars.by_ref() {
                if c == '\u{0007}' || (previous_esc && c == '\\') {
                    break;
                }
                previous_esc = c == '\u{1b}';
            }
        }
        Some('(' | ')' | '*' | '+') => {
            // Charset selection escape (e.g. ESC ( B): swallow the designator.
            let _ = chars.next();
        }
        Some(_) => {
            // Two-character escape (e.g. ESC c).
        }
        None => {}
    }
}

/// Truncates a string to at most `max_chars` Unicode scalar values.
pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars).collect();
    out.push_str("...[truncated]");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_ansi_osc_and_bidi() {
        let input = "hi\u{1b}[31mred\u{1b}[0m\u{1b}]0;title\u{7}\u{202e}evil\u{0000}\r\nok";
        let sanitized = sanitize_terminal_text(input);
        assert_eq!(sanitized, "hiredevil\nok");
        assert!(!sanitized.contains('\u{1b}'));
        assert!(!sanitized.contains('\u{7}'));
        assert!(!sanitized.contains('\u{202e}'));
    }

    #[test]
    fn removes_osc_with_st_terminator() {
        assert_eq!(
            sanitize_terminal_text("a\u{1b}]8;;https://x\u{1b}\\b"),
            "ab"
        );
    }

    #[test]
    fn truncates_by_chars() {
        assert_eq!(truncate_chars("abcdef", 3), "abc...[truncated]");
        assert_eq!(truncate_chars("abc", 3), "abc");
    }
}
