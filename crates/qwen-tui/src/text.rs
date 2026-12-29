//! Styled line primitives, display-width measurement, and word wrapping.

use ratatui::style::Style;
use unicode_width::UnicodeWidthChar;

/// A span of uniformly styled text without newlines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyledSpan {
    /// Text content.
    pub text: String,
    /// Trusted style derived from the theme.
    pub style: Style,
}

/// A single line composed of styled spans.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StyledLine {
    /// Spans in visual order.
    pub spans: Vec<StyledSpan>,
}

impl StyledLine {
    /// Creates an empty line.
    pub const fn new() -> Self {
        Self { spans: Vec::new() }
    }

    /// Creates a line with one span.
    pub fn plain(text: impl Into<String>, style: Style) -> Self {
        Self {
            spans: vec![StyledSpan {
                text: text.into(),
                style,
            }],
        }
    }

    /// Appends styled text.
    pub fn push(&mut self, text: impl Into<String>, style: Style) {
        let text = text.into();
        if text.is_empty() {
            return;
        }
        if let Some(last) = self.spans.last_mut()
            && last.style == style
        {
            last.text.push_str(&text);
            return;
        }
        self.spans.push(StyledSpan { text, style });
    }

    /// Appends another line's spans.
    pub fn extend_line(&mut self, other: Self) {
        for span in other.spans {
            self.push(span.text, span.style);
        }
    }

    /// Returns true when the line has no visible text.
    pub fn is_blank(&self) -> bool {
        self.width() == 0
    }

    /// Returns the display width of the line in cells.
    pub fn width(&self) -> usize {
        self.spans
            .iter()
            .map(|span| display_width(&span.text))
            .sum()
    }

    /// Returns the plain text content without styles.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }

    /// Truncates the line to `max_width` cells, adding an ellipsis when cut.
    pub fn truncate_end(&mut self, max_width: usize) {
        if self.width() <= max_width {
            return;
        }
        let mut out = Self::new();
        if max_width == 0 {
            *self = out;
            return;
        }
        let target = max_width.saturating_sub(1);
        let mut used = 0;
        let mut ellipsis_style = self
            .spans
            .first()
            .map_or_else(Style::default, |span| span.style);
        'outer: for span in &self.spans {
            for ch in span.text.chars() {
                let width = char_width(ch);
                if used + width > target {
                    ellipsis_style = span.style;
                    break 'outer;
                }
                out.push(ch.to_string(), span.style);
                used += width;
            }
        }
        if max_width > 0 {
            out.push("…", ellipsis_style);
        }
        *self = out;
    }

    /// Pads the line with spaces to `width` cells.
    pub fn pad_to(&mut self, width: usize, style: Style) {
        let current = self.width();
        if current < width {
            self.push(" ".repeat(width - current), style);
        }
    }
}

/// Returns the display width of a string in terminal cells.
pub fn display_width(input: &str) -> usize {
    input
        .chars()
        .filter(|ch| !ch.is_control())
        .map(char_width)
        .sum()
}

/// Returns the display width of one character.
pub fn char_width(ch: char) -> usize {
    if ch == '\t' {
        return 4;
    }
    UnicodeWidthChar::width(ch).unwrap_or(0)
}

/// Truncates plain text to a display width, adding an ellipsis when cut.
pub fn truncate_text(input: &str, max_width: usize) -> String {
    let mut line = StyledLine::plain(input, Style::default());
    line.truncate_end(max_width);
    line.plain_text()
}

#[derive(Debug, Clone)]
struct StyledChar {
    ch: char,
    style: Style,
}

impl StyledChar {
    fn width(&self) -> usize {
        char_width(self.ch)
    }
}

fn cells_width(cells: &[StyledChar]) -> usize {
    cells.iter().map(StyledChar::width).sum()
}

fn trim_end_cells(mut cells: Vec<StyledChar>) -> Vec<StyledChar> {
    while cells
        .last()
        .is_some_and(|cell| cell.ch == ' ' || cell.ch == '\t')
    {
        cells.pop();
    }
    cells
}

fn cells_to_line(cells: Vec<StyledChar>) -> StyledLine {
    let mut line = StyledLine::new();
    for cell in cells {
        line.push(cell.ch.to_string(), cell.style);
    }
    line
}

fn wrap_cells(cells: Vec<StyledChar>, width: usize) -> Vec<StyledLine> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut current: Vec<StyledChar> = Vec::new();
    let mut current_width = 0;

    for cell in cells {
        let cell_width = cell.width();
        if cell.ch == '\t' {
            // Expand tabs in place as spaces so wrapping and widths agree.
            for _ in 0..cell_width {
                let space = StyledChar {
                    ch: ' ',
                    style: cell.style,
                };
                push_wrapped_char(space, &mut lines, &mut current, &mut current_width, width);
            }
            continue;
        }
        if cell_width == 0 {
            current.push(cell);
            continue;
        }
        push_wrapped_char(cell, &mut lines, &mut current, &mut current_width, width);
    }
    lines.push(cells_to_line(trim_end_cells(current)));
    if lines.is_empty() {
        lines.push(StyledLine::new());
    }
    lines
}

fn push_wrapped_char(
    cell: StyledChar,
    lines: &mut Vec<StyledLine>,
    current: &mut Vec<StyledChar>,
    current_width: &mut usize,
    width: usize,
) {
    let cell_width = cell.width();
    if *current_width + cell_width <= width {
        current.push(cell);
        *current_width += cell_width;
        return;
    }
    if cell.ch == ' ' {
        lines.push(cells_to_line(trim_end_cells(std::mem::take(current))));
        *current_width = 0;
        return;
    }
    if let Some(position) = current.iter().rposition(|item| item.ch == ' ')
        && position > 0
    {
        let line: Vec<StyledChar> = current.drain(..position).collect();
        if !current.is_empty() {
            current.remove(0);
        }
        while current
            .first()
            .is_some_and(|item| item.ch == ' ' || item.ch == '\t')
        {
            current.remove(0);
        }
        lines.push(cells_to_line(trim_end_cells(line)));
        *current_width = cells_width(current);
        if *current_width + cell_width <= width {
            current.push(cell);
            *current_width += cell_width;
        } else {
            lines.push(cells_to_line(trim_end_cells(std::mem::take(current))));
            current.push(cell);
            *current_width = cell_width;
        }
        return;
    }
    lines.push(cells_to_line(trim_end_cells(std::mem::take(current))));
    *current_width = 0;
    current.push(cell);
    *current_width = cell_width;
}

/// Wraps a styled line at word boundaries to `width` cells.
///
/// The function never panics and always returns at least one line.
pub fn wrap_line(line: &StyledLine, width: usize) -> Vec<StyledLine> {
    let mut source_lines: Vec<Vec<StyledChar>> = vec![Vec::new()];
    for span in &line.spans {
        for ch in span.text.chars() {
            if ch == '\n' || ch == '\r' {
                if ch == '\r' {
                    continue;
                }
                source_lines.push(Vec::new());
            } else if let Some(current) = source_lines.last_mut() {
                current.push(StyledChar {
                    ch,
                    style: span.style,
                });
            }
        }
    }
    let mut out = Vec::new();
    for source in source_lines {
        out.extend(wrap_cells(source, width));
    }
    if out.is_empty() {
        out.push(StyledLine::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Color;

    #[test]
    fn width_handles_wide_characters() {
        assert_eq!(display_width("abc"), 3);
        assert_eq!(display_width("项目"), 4);
    }

    #[test]
    fn truncates_with_ellipsis() {
        assert_eq!(truncate_text("abcdef", 4), "abc…");
        assert_eq!(truncate_text("abc", 4), "abc");
        assert_eq!(truncate_text("abc", 0), "");
    }

    #[test]
    fn wraps_at_word_boundaries_and_preserves_styles() {
        let style = Style::default().fg(Color::Red);
        let line = StyledLine::plain("hello world again", style);
        let wrapped = wrap_line(&line, 11);
        let texts: Vec<String> = wrapped.iter().map(StyledLine::plain_text).collect();
        assert_eq!(texts, vec!["hello world", "again"]);
        assert!(wrapped.iter().all(|line| line.spans[0].style == style));
    }

    #[test]
    fn wraps_long_words_and_blank_lines() {
        let line = StyledLine::plain("abcdefgh", Style::default());
        let texts: Vec<String> = wrap_line(&line, 3)
            .iter()
            .map(StyledLine::plain_text)
            .collect();
        assert_eq!(texts, vec!["abc", "def", "gh"]);
        let blank = wrap_line(&StyledLine::new(), 10);
        assert_eq!(blank.len(), 1);
        assert!(blank[0].is_blank());
    }
}
