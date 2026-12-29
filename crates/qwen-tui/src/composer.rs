//! Multiline prompt composer with history and slash-command suggestions.

/// A static slash command offered by the built-in composer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlashCommand {
    /// Command text including the leading slash.
    pub name: &'static str,
    /// Short description shown in the suggestion list.
    pub description: &'static str,
}

/// Slash commands implemented by the Rust TUI.
pub const SLASH_COMMANDS: &[SlashCommand] = &[
    SlashCommand {
        name: "/help",
        description: "Show help and keyboard shortcuts",
    },
    SlashCommand {
        name: "/clear",
        description: "Clear conversation history and screen",
    },
    SlashCommand {
        name: "/theme",
        description: "Switch between Qwen Dark and Qwen Light",
    },
    SlashCommand {
        name: "/quit",
        description: "Exit Qwen Code",
    },
    SlashCommand {
        name: "/exit",
        description: "Exit Qwen Code",
    },
];

/// Filters slash commands matching the current input.
pub fn filter_commands(input: &str) -> Vec<&'static SlashCommand> {
    if !input.starts_with('/') || input.contains('\n') || input.contains(' ') {
        return Vec::new();
    }
    SLASH_COMMANDS
        .iter()
        .filter(|command| command.name.starts_with(input))
        .collect()
}

/// Multiline text buffer with cursor, history navigation, and edits.
#[derive(Debug, Clone)]
pub struct Composer {
    lines: Vec<Vec<char>>,
    cursor_row: usize,
    cursor_col: usize,
    history: Vec<String>,
    history_index: Option<usize>,
    draft: String,
}

impl Default for Composer {
    fn default() -> Self {
        Self::new()
    }
}

impl Composer {
    /// Creates an empty composer with one editable line.
    pub fn new() -> Self {
        Self {
            lines: vec![Vec::new()],
            cursor_row: 0,
            cursor_col: 0,
            history: Vec::new(),
            history_index: None,
            draft: String::new(),
        }
    }

    /// Returns the full text joined with newlines.
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.iter().collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Returns whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    /// Returns the number of editable lines.
    pub const fn line_count(&self) -> usize {
        self.lines.len()
    }

    /// Returns the cursor as `(row, char_column)`.
    pub const fn cursor(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// Returns the chars of a specific line.
    pub fn line_chars(&self, row: usize) -> &[char] {
        self.lines.get(row).map_or(&[], Vec::as_slice)
    }

    /// Clears the buffer and resets history navigation.
    pub fn clear(&mut self) {
        self.lines = vec![Vec::new()];
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.history_index = None;
        self.draft.clear();
    }

    /// Replaces the buffer content and moves the cursor to the end.
    pub fn set_text(&mut self, text: &str) {
        self.set_text_inner(text);
        self.history_index = None;
        self.draft.clear();
    }

    fn set_text_inner(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        self.lines = normalized
            .split('\n')
            .map(|line| line.chars().collect())
            .collect();
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }
        self.cursor_row = self.lines.len() - 1;
        self.cursor_col = self.lines[self.cursor_row].len();
    }

    fn reset_history_navigation(&mut self) {
        self.history_index = None;
        self.draft.clear();
    }

    /// Inserts one character at the cursor.
    pub fn insert_char(&mut self, ch: char) {
        if ch == '\n' {
            self.newline();
            return;
        }
        if ch == '\r' {
            return;
        }
        if ch.is_control() {
            return;
        }
        self.reset_history_navigation();
        if let Some(line) = self.lines.get_mut(self.cursor_row) {
            let index = self.cursor_col.min(line.len());
            line.insert(index, ch);
            self.cursor_col = index + 1;
        }
    }

    /// Inserts pasted text, preserving newlines.
    pub fn insert_text(&mut self, text: &str) {
        self.reset_history_navigation();
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let chars: Vec<char> = normalized.chars().collect();
        for ch in chars {
            if ch == '\n' {
                self.newline_without_reset();
            } else if ch == '\t' {
                for _ in 0..4 {
                    self.insert_char_without_reset(' ');
                }
            } else if !ch.is_control() {
                self.insert_char_without_reset(ch);
            }
        }
    }

    fn insert_char_without_reset(&mut self, ch: char) {
        if let Some(line) = self.lines.get_mut(self.cursor_row) {
            let index = self.cursor_col.min(line.len());
            line.insert(index, ch);
            self.cursor_col = index + 1;
        }
    }

    /// Splits the current line at the cursor.
    pub fn newline(&mut self) {
        self.reset_history_navigation();
        self.newline_without_reset();
    }

    fn newline_without_reset(&mut self) {
        let row = self.cursor_row.min(self.lines.len().saturating_sub(1));
        let Some(line) = self.lines.get_mut(row) else {
            return;
        };
        let index = self.cursor_col.min(line.len());
        let tail = line.split_off(index);
        self.lines.insert(row + 1, tail);
        self.cursor_row = row + 1;
        self.cursor_col = 0;
    }

    /// Deletes the character before the cursor or joins lines.
    pub fn backspace(&mut self) {
        self.reset_history_navigation();
        if self.cursor_col > 0 {
            if let Some(line) = self.lines.get_mut(self.cursor_row) {
                let index = self.cursor_col.min(line.len());
                if index > 0 {
                    line.remove(index - 1);
                    self.cursor_col = index - 1;
                }
            }
        } else if self.cursor_row > 0 && self.cursor_row < self.lines.len() {
            let row = self.cursor_row;
            let previous_len = self.lines.get(row - 1).map_or(0, Vec::len);
            let current = self.lines.remove(row);
            if let Some(previous) = self.lines.get_mut(row - 1) {
                previous.extend(current);
            }
            self.cursor_row = row - 1;
            self.cursor_col = previous_len;
        }
    }

    /// Deletes the character after the cursor or joins the next line.
    pub fn delete(&mut self) {
        self.reset_history_navigation();
        let row = self.cursor_row;
        let col = self.cursor_col;
        let at_end = self.lines.get(row).is_some_and(|line| col >= line.len());
        if !at_end {
            if let Some(line) = self.lines.get_mut(row) {
                let index = col.min(line.len().saturating_sub(1));
                if index < line.len() {
                    line.remove(index);
                }
            }
        } else if row + 1 < self.lines.len() {
            let next = self.lines.remove(row + 1);
            if let Some(line) = self.lines.get_mut(row) {
                line.extend(next);
            }
        }
    }

    /// Moves the cursor one character left, wrapping onto the previous line.
    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.lines[self.cursor_row].len();
        }
    }

    /// Moves the cursor one character right, wrapping onto the next line.
    pub fn move_right(&mut self) {
        let line_len = self.lines.get(self.cursor_row).map_or(0, Vec::len);
        if self.cursor_col < line_len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    /// Moves the cursor to the previous visual line, preserving column if possible.
    pub fn move_up(&mut self) -> bool {
        if self.cursor_row == 0 {
            return false;
        }
        self.cursor_row -= 1;
        let len = self.lines[self.cursor_row].len();
        self.cursor_col = self.cursor_col.min(len);
        true
    }

    /// Moves the cursor to the next visual line, preserving column if possible.
    pub fn move_down(&mut self) -> bool {
        if self.cursor_row + 1 >= self.lines.len() {
            return false;
        }
        self.cursor_row += 1;
        let len = self.lines[self.cursor_row].len();
        self.cursor_col = self.cursor_col.min(len);
        true
    }

    /// Moves the cursor to the start of the current line.
    pub const fn home(&mut self) {
        self.cursor_col = 0;
    }

    /// Moves the cursor to the end of the current line.
    pub fn end(&mut self) {
        self.cursor_col = self.lines.get(self.cursor_row).map_or(0, Vec::len);
    }

    /// Adds a submitted prompt to bounded-up history.
    pub fn push_history(&mut self, prompt: &str) {
        let prompt = prompt.trim();
        if prompt.is_empty() {
            return;
        }
        if self.history.last().is_none_or(|item| item != prompt) {
            self.history.push(prompt.to_string());
            if self.history.len() > 200 {
                self.history.remove(0);
            }
        }
        self.history_index = None;
        self.draft.clear();
    }

    /// Recalls the previous prompt in history.
    pub fn history_previous(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        match self.history_index {
            None => {
                self.draft = self.text();
                let index = self.history.len() - 1;
                self.history_index = Some(index);
                self.set_text_inner(&self.history[index].clone());
                true
            }
            Some(index) if index > 0 => {
                let next = index - 1;
                self.history_index = Some(next);
                self.set_text_inner(&self.history[next].clone());
                true
            }
            Some(_) => true,
        }
    }

    /// Recalls the next prompt in history or restores the draft.
    pub fn history_next(&mut self) -> bool {
        let Some(index) = self.history_index else {
            return false;
        };
        if index + 1 < self.history.len() {
            let next = index + 1;
            self.history_index = Some(next);
            self.set_text_inner(&self.history[next].clone());
        } else {
            let draft = self.draft.clone();
            self.history_index = None;
            self.draft.clear();
            self.set_text_inner(&draft);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_multiline_text() {
        let mut composer = Composer::new();
        composer.insert_text("hello world");
        composer.move_left();
        composer.move_left();
        composer.move_left();
        composer.move_left();
        composer.move_left();
        composer.newline();
        assert_eq!(composer.text(), "hello \nworld");
        assert_eq!(composer.cursor(), (1, 0));
        composer.backspace();
        assert_eq!(composer.text(), "hello world");
        composer.delete();
        assert_eq!(composer.text(), "hello orld");
    }

    #[test]
    fn supports_delete_join_and_navigation() {
        let mut composer = Composer::new();
        composer.insert_text("one\ntwo");
        composer.move_left();
        composer.home();
        composer.move_up();
        composer.end();
        composer.delete();
        assert_eq!(composer.text(), "onetwo");
        composer.home();
        composer.move_right();
        composer.insert_char('!');
        assert_eq!(composer.text(), "o!netwo");
    }

    #[test]
    fn navigates_history_and_restores_draft() {
        let mut composer = Composer::new();
        composer.push_history("first");
        composer.push_history("second");
        composer.set_text("draft");
        assert!(composer.history_previous());
        assert_eq!(composer.text(), "second");
        assert!(composer.history_previous());
        assert_eq!(composer.text(), "first");
        assert!(composer.history_next());
        assert_eq!(composer.text(), "second");
        assert!(composer.history_next());
        assert_eq!(composer.text(), "draft");
    }

    #[test]
    fn filters_slash_commands() {
        assert_eq!(filter_commands("/he").len(), 1);
        assert_eq!(filter_commands("/he")[0].name, "/help");
        assert_eq!(filter_commands("hello").len(), 0);
        assert_eq!(filter_commands("/help now").len(), 0);
        assert!(
            filter_commands("/hel")
                .iter()
                .all(|cmd| cmd.name.starts_with("/hel"))
        );
    }
}
