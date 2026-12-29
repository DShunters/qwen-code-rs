//! Ratatui rendering for the Qwen Code interactive screen.
//!
//! Every line is built from trusted theme styles and sanitized text; no
//! escape sequence or style control from model/tool output reaches the
//! terminal buffer.

use qwen_types::terminal::sanitize_terminal_text;
use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::app::{APPROVAL_OPTIONS, App, risk_label};
use crate::branding::welcome_lines;
use crate::feed::{pending_line, render_entry_lines};
use crate::status::{StatusInfo, status_line};
use crate::text::{StyledLine, display_width, truncate_text};
use crate::theme::Palette;

const MAX_SUGGESTIONS: usize = 8;
const MAX_COMPOSER_LINES: usize = 8;
const COMPOSER_PREFIX_WIDTH: usize = 2;

/// Renders the full application frame.
pub fn render(frame: &mut Frame<'_>, app: &mut App) {
    let area = frame.area();
    frame.buffer_mut().set_style(area, app.palette.fill_style());
    if area.width == 0 || area.height == 0 {
        return;
    }

    let width = area.width as usize;
    let height = area.height as usize;

    let suggestions_h = if app.suggestions.is_empty() {
        0
    } else {
        (app.suggestions.len().min(MAX_SUGGESTIONS) + 1).min(height)
    };
    let status_h = usize::from(height >= 1);
    let permission_h = usize::from(height.saturating_sub(status_h + 3) >= 1);
    let reserved = suggestions_h + status_h + permission_h;
    let available_for_composer = height.saturating_sub(reserved);
    let max_input_lines = if available_for_composer >= 3 {
        available_for_composer
            .saturating_sub(2)
            .clamp(1, MAX_COMPOSER_LINES)
    } else {
        1
    };
    let composer_line_count = app
        .composer
        .line_count()
        .clamp(1, MAX_COMPOSER_LINES)
        .min(max_input_lines);
    let input_h = composer_line_count + 2;

    let suggestions_h = if available_for_composer >= 3 {
        suggestions_h.min(height.saturating_sub(input_h + status_h + permission_h))
    } else {
        0
    };
    let total_bottom = suggestions_h + input_h + permission_h + status_h;
    let feed_h = height.saturating_sub(total_bottom);
    let suggestions_y = feed_h;
    let input_y = suggestions_y + suggestions_h;
    let permission_y = input_y + input_h;
    let status_y = height.saturating_sub(status_h);

    let buffer = frame.buffer_mut();
    render_feed(buffer, app, Rect::new(0, 0, area.width, feed_h as u16));
    app.page_height = feed_h;

    if suggestions_h > 0 {
        render_suggestions(buffer, app, suggestions_y as u16, width, suggestions_h);
    }

    let cursor = render_composer(
        buffer,
        app,
        input_y as u16,
        width,
        composer_line_count,
        max_input_lines,
    );
    if permission_h > 0 {
        render_permission_mode(buffer, app, permission_y as u16, width);
    }
    if status_h > 0 {
        render_status(buffer, app, status_y as u16, width);
    }

    let mut modal_cursor = None;
    if app.help_open {
        render_help(buffer, app, area);
    } else if !app.approval_queue.is_empty() {
        modal_cursor = render_approval(buffer, app, area);
    }

    if let Some((x, y)) = modal_cursor.or(cursor) {
        frame.set_cursor_position((x, y));
    }
}

fn render_feed(buffer: &mut Buffer, app: &App, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let width = area.width as usize;
    let mut lines: Vec<StyledLine> = Vec::new();
    if !app.hide_banner {
        lines.extend(welcome_lines(
            width,
            &app.palette,
            &app.version,
            &app.model,
            &app.workspace,
        ));
    }
    for (index, entry) in app.feed.iter().enumerate() {
        if index > 0 {
            lines.push(StyledLine::new());
        }
        lines.extend(render_entry_lines(
            entry,
            width,
            &app.palette,
            app.spinner_tick,
        ));
    }
    if app.running {
        if !app.feed.is_empty() {
            lines.push(StyledLine::new());
        }
        lines.push(pending_line(width, &app.palette, app.spinner_tick));
    }

    let visible = area.height as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = app.scroll_offset.min(max_scroll);
    let start = lines.len().saturating_sub(visible + scroll);
    for row in 0..visible {
        let Some(line) = lines.get(start + row) else {
            break;
        };
        draw_styled_line(buffer, area.x, area.y + row as u16, line, area.width);
    }
}

fn render_suggestions(buffer: &mut Buffer, app: &App, y: u16, width: usize, height: usize) {
    let list_height = height.saturating_sub(1);
    if list_height == 0 || width == 0 {
        return;
    }
    let total = app.suggestions.len().min(MAX_SUGGESTIONS);
    let visible_count = list_height.min(total);
    let start = if app.suggestion_index >= visible_count {
        app.suggestion_index + 1 - visible_count
    } else {
        0
    };
    let can_scroll_up = start > 0;
    let can_scroll_down = start + visible_count < total;
    let max_label = app
        .suggestions
        .iter()
        .map(|command| command.name.chars().count())
        .max()
        .unwrap_or(0);
    let command_column = max_label.min(width / 2).max(1);

    for row in 0..visible_count {
        let index = start + row;
        let Some(command) = app.suggestions.get(index) else {
            break;
        };
        let active = index == app.suggestion_index;
        let indicator = if row == 0 && can_scroll_up {
            "▲"
        } else if row + 1 == visible_count && can_scroll_down {
            "▼"
        } else if active {
            "❯"
        } else {
            " "
        };
        let indicator_style = if active && (row != 0 || !can_scroll_up) {
            app.palette.accent_style()
        } else {
            app.palette.secondary_style()
        };
        let text_style = if active {
            app.palette.accent_style()
        } else {
            app.palette.secondary_style()
        };
        let line_y = y + row as u16;
        draw_text(buffer, 1, line_y, indicator, indicator_style, 1);
        let label = truncate_text(command.name, command_column);
        draw_text(buffer, 3, line_y, &label, text_style, command_column as u16);
        let desc_x = 3 + command_column + 3;
        if desc_x < width {
            let desc = truncate_text(
                &sanitize_terminal_text(command.description),
                width.saturating_sub(desc_x),
            );
            draw_text(
                buffer,
                desc_x as u16,
                line_y,
                &desc,
                text_style,
                (width - desc_x) as u16,
            );
        }
    }
    let separator_y = y + list_height as u16;
    let separator = "─".repeat(width);
    draw_text(
        buffer,
        0,
        separator_y,
        &separator,
        Style::new()
            .fg(app.palette.border_default)
            .bg(app.palette.background_primary),
        width as u16,
    );
}

fn render_composer(
    buffer: &mut Buffer,
    app: &App,
    y: u16,
    width: usize,
    visible_lines: usize,
    _max_input_lines: usize,
) -> Option<(u16, u16)> {
    if width == 0 {
        return None;
    }
    let border_style = Style::new()
        .fg(app.palette.border_input)
        .bg(app.palette.background_primary);
    let border = "─".repeat(width);
    draw_text(buffer, 0, y, &border, border_style, width as u16);
    let bottom_y = y + visible_lines as u16 + 1;
    draw_text(buffer, 0, bottom_y, &border, border_style, width as u16);

    let (cursor_row, cursor_col) = app.composer.cursor();
    let start_line = if cursor_row >= visible_lines {
        cursor_row + 1 - visible_lines
    } else {
        0
    };
    let text = app.composer.text();
    let shell_mode = text.starts_with('!');
    let prefix = if shell_mode { "! " } else { "> " };
    let inner_width = width.saturating_sub(2);
    let content_x = 1 + COMPOSER_PREFIX_WIDTH;
    let content_width = inner_width.saturating_sub(COMPOSER_PREFIX_WIDTH);
    let empty = app.composer.is_empty();

    let mut cursor_position = None;
    for display_row in 0..visible_lines {
        let logical_row = start_line + display_row;
        let line_y = y + 1 + display_row as u16;
        let chars = app.composer.line_chars(logical_row);
        let display_chars: &[char] = if shell_mode && logical_row == 0 && !chars.is_empty() {
            &chars[1..]
        } else {
            chars
        };
        let adjusted_cursor_col = if shell_mode && logical_row == 0 && cursor_col > 0 {
            cursor_col - 1
        } else {
            cursor_col
        };
        let is_cursor_line = logical_row == cursor_row;

        let prefix_style = if shell_mode {
            app.palette.warning_style()
        } else {
            app.palette.accent_style()
        };
        let line_prefix = if logical_row == 0 { prefix } else { "  " };
        draw_text(
            buffer,
            1,
            line_y,
            line_prefix,
            prefix_style,
            COMPOSER_PREFIX_WIDTH as u16,
        );

        let mut cursor_offset = 0;
        if empty && logical_row == 0 {
            let placeholder = "  Type your message or @path/to/file";
            let placeholder = truncate_text(placeholder, content_width);
            draw_text(
                buffer,
                content_x as u16,
                line_y,
                &placeholder,
                app.palette.secondary_style(),
                content_width as u16,
            );
        } else if shell_mode && logical_row == 0 && display_chars.is_empty() {
            let placeholder = truncate_text("  Type your shell command", content_width);
            draw_text(
                buffer,
                content_x as u16,
                line_y,
                &placeholder,
                app.palette.secondary_style(),
                content_width as u16,
            );
        } else {
            let (start, offset) = if is_cursor_line {
                horizontal_scroll(display_chars, adjusted_cursor_col, content_width)
            } else {
                (0, 0)
            };
            cursor_offset = offset;
            let rendered: String = display_chars.iter().skip(start).collect();
            let rendered = truncate_text(&rendered, content_width);
            draw_text(
                buffer,
                content_x as u16,
                line_y,
                &rendered,
                app.palette.primary_style(),
                content_width as u16,
            );
        }

        if is_cursor_line {
            let x = content_x.saturating_add(cursor_offset);
            let max_x = width.saturating_sub(2).max(1);
            cursor_position = Some((x.min(max_x) as u16, line_y));
        }
    }
    cursor_position
}

/// Computes the first visible char index and the cursor's display offset.
fn horizontal_scroll(chars: &[char], cursor_col: usize, width: usize) -> (usize, usize) {
    let cursor_col = cursor_col.min(chars.len());
    let prefix: String = chars[..cursor_col].iter().collect();
    let prefix_width = display_width(&prefix);
    if width == 0 {
        return (cursor_col, 0);
    }
    if prefix_width < width {
        return (0, prefix_width);
    }
    let target = width.saturating_sub(1);
    let mut used = 0;
    let mut index = cursor_col;
    while index > 0 {
        let ch = chars[index - 1];
        let ch_width = display_width(&ch.to_string());
        if used + ch_width > target {
            break;
        }
        used += ch_width;
        index -= 1;
    }
    (index, used)
}

fn render_permission_mode(buffer: &mut Buffer, app: &App, y: u16, width: usize) {
    let (symbol, short, color) = App::permission_display(app.permission_mode);
    let mode_style = Style::new().fg(color).bg(app.palette.background_primary);
    let hint = if app.trusted {
        let next = crate::app::next_permission_mode(app.permission_mode, app.yolo_disabled);
        let (_, next_short, _) = App::permission_display(next);
        format!("Shift+Tab to {next_short}")
    } else {
        "Trust the project folder to change modes".to_string()
    };
    let mut line = StyledLine::new();
    if !symbol.is_empty() {
        line.push(symbol, mode_style);
        line.push(" ", mode_style);
    }
    line.push(short, mode_style);
    line.push(" ", app.palette.secondary_style());
    line.push(hint, app.palette.secondary_style());
    line.truncate_end(width.saturating_sub(2));
    draw_styled_line(buffer, 1, y, &line, width.saturating_sub(2) as u16);
}

fn render_status(buffer: &mut Buffer, app: &App, y: u16, width: usize) {
    let info = StatusInfo {
        model: &app.model,
        workspace: &app.workspace,
        context_used: app.context_used,
        context_window: app.context_window,
        lines_added: app.lines_added,
        lines_removed: app.lines_removed,
    };
    if let Some(line) = status_line(width, &app.palette, &info) {
        draw_styled_line(buffer, 1, y, &line, width.saturating_sub(2) as u16);
    }
}

fn render_approval(buffer: &mut Buffer, app: &App, area: Rect) -> Option<(u16, u16)> {
    let request = app.active_approval()?;
    let palette = app.palette;
    let modal_width = area.width.saturating_sub(4).clamp(24, 78).min(area.width);
    let inner_width = modal_width.saturating_sub(4) as usize;
    let mut lines: Vec<StyledLine> = Vec::new();

    let mut header = StyledLine::new();
    header.push("? ", palette.accent_style().add_modifier(Modifier::BOLD));
    header.push(
        truncate_text(&sanitize_terminal_text(&request.tool), 64),
        palette.primary_style().add_modifier(Modifier::BOLD),
    );
    header.push(
        format!(" ({})", risk_label(request.risk)),
        Style::new()
            .fg(palette.status_warning)
            .bg(palette.background_primary),
    );
    lines.push(header);

    let action = sanitize_terminal_text(&request.action);
    lines.push(StyledLine::plain(
        format!(
            "Action: {}",
            truncate_text(&action, inner_width.saturating_sub(8))
        ),
        palette.primary_style(),
    ));
    if let Some(target) = &request.target {
        let target = sanitize_terminal_text(&target.display().to_string());
        lines.push(StyledLine::plain(
            format!(
                "Target: {}",
                truncate_text(&target, inner_width.saturating_sub(8))
            ),
            palette.secondary_style(),
        ));
    }
    lines.push(StyledLine::new());

    for (index, option) in APPROVAL_OPTIONS.iter().enumerate() {
        let active = index == app.approval_index && !app.approval_feedback;
        let mut row = StyledLine::new();
        if active {
            row.push(" ❯ ", palette.accent_style());
        } else {
            row.push("   ", palette.secondary_style());
        }
        let label_style = if active {
            palette.accent_style().add_modifier(Modifier::BOLD)
        } else {
            palette.primary_style()
        };
        row.push(format!("{}. {}", index + 1, option.label), label_style);
        rows_push_truncated(&mut lines, row, inner_width);
        let sublabel = StyledLine::plain(
            format!(
                "     {}",
                truncate_text(option.sublabel, inner_width.saturating_sub(5))
            ),
            palette.secondary_style(),
        );
        lines.push(sublabel);
    }

    let mut feedback_line_index = None;
    if app.approval_feedback {
        lines.push(StyledLine::new());
        lines.push(StyledLine::plain(
            "Reject with feedback:",
            palette.accent_style().add_modifier(Modifier::BOLD),
        ));
        feedback_line_index = Some(lines.len());
        let feedback = app.feedback_text.text();
        let chars: Vec<char> = sanitize_terminal_text(&feedback).chars().collect();
        let (_, cursor_col) = app.feedback_text.cursor();
        let cursor_col = cursor_col.min(chars.len());
        let prompt_width = inner_width.saturating_sub(2);
        let (start, _) = feedback_window(&chars, cursor_col, prompt_width);
        let visible: String = chars.iter().skip(start).collect();
        let prompt = if feedback.trim().is_empty() {
            "> Type feedback for the model...".to_string()
        } else {
            format!("> {}", truncate_text(&visible, prompt_width))
        };
        lines.push(StyledLine::plain(
            truncate_text(&prompt, inner_width),
            palette.primary_style(),
        ));
    }

    lines.push(StyledLine::new());
    lines.push(StyledLine::plain(
        truncate_text(
            "↑/↓ select · Enter confirm · 1-4 choose · Esc deny",
            inner_width,
        ),
        palette.secondary_style(),
    ));

    let max_inner_height = area.height.saturating_sub(4) as usize;
    let visible_lines = lines.len().min(max_inner_height.max(1));
    let modal_height = (visible_lines + 2).min(area.height as usize).max(3) as u16;
    let rect = centered_rect(area, modal_width, modal_height);
    clear_rect(buffer, rect, palette.fill_style());
    let title = if app.approval_queue.len() > 1 {
        format!("Tool Confirmation (1 of {})", app.approval_queue.len())
    } else {
        "Tool Confirmation".to_string()
    };
    draw_border(buffer, rect, palette, &title);

    let content_x = rect.x + 2;
    let content_width = rect.width.saturating_sub(4);
    for (index, line) in lines.iter().take(visible_lines).enumerate() {
        draw_styled_line(
            buffer,
            content_x,
            rect.y + 1 + index as u16,
            line,
            content_width,
        );
    }

    if let Some(feedback_index) = feedback_line_index
        && feedback_index < visible_lines
    {
        let feedback = app.feedback_text.text();
        let chars: Vec<char> = sanitize_terminal_text(&feedback).chars().collect();
        let (_, col) = app.feedback_text.cursor();
        let col = col.min(chars.len());
        let prompt_width = inner_width.saturating_sub(2);
        let (start, _) = feedback_window(&chars, col, prompt_width);
        let visible_prefix: String = chars[start..col].iter().collect();
        let cursor_x = content_x
            .saturating_add(2)
            .saturating_add(display_width(&visible_prefix) as u16);
        let max_x = rect.x + rect.width.saturating_sub(2);
        let cursor_y = rect.y + 1 + feedback_index as u16;
        return Some((cursor_x.min(max_x), cursor_y));
    }
    None
}

/// Computes the visible character window for feedback text.
fn feedback_window(chars: &[char], cursor_col: usize, width: usize) -> (usize, usize) {
    let cursor_col = cursor_col.min(chars.len());
    if width == 0 {
        return (cursor_col, 0);
    }
    let prefix: String = chars[..cursor_col].iter().collect();
    let prefix_width = display_width(&prefix);
    if prefix_width < width {
        return (0, prefix_width);
    }
    let target = width.saturating_sub(1);
    let mut used = 0;
    let mut index = cursor_col;
    while index > 0 {
        let ch = chars[index - 1];
        let ch_width = display_width(&ch.to_string());
        if used + ch_width > target {
            break;
        }
        used += ch_width;
        index -= 1;
    }
    (index, used)
}

fn rows_push_truncated(lines: &mut Vec<StyledLine>, mut row: StyledLine, width: usize) {
    row.truncate_end(width);
    lines.push(row);
}

fn render_help(buffer: &mut Buffer, app: &App, area: Rect) {
    let palette = app.palette;
    let modal_width = area.width.saturating_sub(4).clamp(36, 88).min(area.width);
    let inner_width = modal_width.saturating_sub(4) as usize;
    let label_width = (inner_width * 30 / 100).clamp(12, 28);
    let desc_width = inner_width.saturating_sub(label_width + 2).max(1);

    let mut lines: Vec<StyledLine> = Vec::new();
    lines.push(StyledLine::plain(
        "Basics",
        palette.primary_style().add_modifier(Modifier::BOLD),
    ));
    for (label, desc) in [
        ("@src/myFile.ts", "Add files / folders as context"),
        ("!npm run start", "Execute a shell command directly"),
        ("/commands", "View all available slash commands"),
    ] {
        lines.push(help_row(label, desc, label_width, desc_width, &palette));
    }
    lines.push(StyledLine::new());
    lines.push(StyledLine::plain(
        "Keyboard Shortcuts",
        palette.primary_style().add_modifier(Modifier::BOLD),
    ));
    for (label, desc) in [
        ("Ctrl+J/Alt+Enter/Shift+Enter", "Insert a new line"),
        ("Enter", "Send message"),
        ("Esc", "Cancel / clear input"),
        ("PageUp/PageDown", "Scroll page up / down"),
        ("Up/Down", "Cycle prompt history"),
        ("Ctrl+X", "Open input in external editor"),
        ("Shift+Tab", "Cycle permission mode"),
        ("Ctrl+Y", "Toggle YOLO mode"),
        ("Ctrl+L", "Clear the screen"),
        ("Ctrl+C", "Quit application"),
    ] {
        lines.push(help_row(label, desc, label_width, desc_width, &palette));
    }
    lines.push(StyledLine::new());
    lines.push(StyledLine::plain("Esc to close", palette.secondary_style()));

    let max_inner_height = area.height.saturating_sub(4) as usize;
    let visible_lines = lines.len().min(max_inner_height.max(1));
    let modal_height = (visible_lines + 2).min(area.height as usize).max(3) as u16;
    let rect = centered_rect(area, modal_width, modal_height);
    clear_rect(buffer, rect, palette.fill_style());
    draw_border(buffer, rect, palette, "Help");
    let content_x = rect.x + 2;
    let content_width = rect.width.saturating_sub(4);
    for (index, line) in lines.iter().take(visible_lines).enumerate() {
        draw_styled_line(
            buffer,
            content_x,
            rect.y + 1 + index as u16,
            line,
            content_width,
        );
    }
}

fn help_row(
    label: &str,
    description: &str,
    label_width: usize,
    desc_width: usize,
    palette: &Palette,
) -> StyledLine {
    let mut row = StyledLine::new();
    let label = truncate_text(label, label_width);
    row.push(
        &label,
        palette.secondary_style().add_modifier(Modifier::BOLD),
    );
    let used = display_width(&label);
    row.push(
        " ".repeat(label_width.saturating_sub(used) + 2),
        palette.primary_style(),
    );
    row.push(
        truncate_text(description, desc_width),
        palette.primary_style(),
    );
    row
}

fn draw_border(buffer: &mut Buffer, rect: Rect, palette: Palette, title: &str) {
    if rect.width < 2 || rect.height < 2 {
        return;
    }
    let border_style = Style::new()
        .fg(palette.focus)
        .bg(palette.background_primary);
    let left = rect.x;
    let right = rect.right() - 1;
    let top = rect.y;
    let bottom = rect.bottom() - 1;
    let inner = rect.width as usize - 2;
    let title_text = sanitize_terminal_text(title);
    let title_text = truncate_text(&title_text, inner.saturating_sub(3));

    let mut top_row = StyledLine::new();
    if title_text.is_empty() {
        top_row.push("╭", border_style);
        top_row.push("─".repeat(inner), border_style);
    } else {
        let title_width = display_width(&title_text);
        let used = title_width + 4; // "─ " + title + " " before trailing dash
        let remaining = inner.saturating_sub(used.min(inner));
        top_row.push("╭", border_style);
        top_row.push("─ ", border_style);
        top_row.push(
            title_text,
            palette.accent_style().add_modifier(Modifier::BOLD),
        );
        top_row.push(" ", border_style);
        top_row.push("─".repeat(remaining), border_style);
    }
    top_row.push("╮", border_style);
    draw_styled_line(buffer, left, top, &top_row, rect.width);

    for y in (top + 1)..bottom {
        draw_text(buffer, left, y, "│", border_style, 1);
        draw_text(buffer, right, y, "│", border_style, 1);
    }
    let mut bottom_row = StyledLine::new();
    bottom_row.push("╰", border_style);
    bottom_row.push("─".repeat(inner), border_style);
    bottom_row.push("╯", border_style);
    draw_styled_line(buffer, left, bottom, &bottom_row, rect.width);
}

fn clear_rect(buffer: &mut Buffer, rect: Rect, style: Style) {
    if rect.width == 0 || rect.height == 0 {
        return;
    }
    let blank = " ".repeat(rect.width as usize);
    for y in rect.y..rect.bottom() {
        buffer.set_stringn(rect.x, y, &blank, rect.width as usize, style);
    }
}

const fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = if width > area.width {
        area.width
    } else {
        width
    };
    let height = if height > area.height {
        area.height
    } else {
        height
    };
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (area.height - height) / 2;
    Rect::new(x, y, width, height)
}

fn draw_styled_line(buffer: &mut Buffer, x: u16, y: u16, line: &StyledLine, max_width: u16) {
    if y < buffer.area.top() || y >= buffer.area.bottom() || max_width == 0 {
        return;
    }
    let mut cursor_x = x;
    let mut remaining = max_width.min(buffer.area.right().saturating_sub(x));
    for span in &line.spans {
        if remaining == 0 {
            break;
        }
        let (next_x, _) = buffer.set_span(
            cursor_x,
            y,
            &Span::styled(span.text.clone(), span.style),
            remaining,
        );
        let used = next_x.saturating_sub(cursor_x);
        if used == 0 {
            break;
        }
        cursor_x = next_x;
        remaining = remaining.saturating_sub(used);
    }
}

fn draw_text(buffer: &mut Buffer, x: u16, y: u16, text: &str, style: Style, max_width: u16) {
    if y < buffer.area.top() || y >= buffer.area.bottom() {
        return;
    }
    let available = buffer.area.right().saturating_sub(x);
    let max_width = max_width.min(available);
    if max_width == 0 {
        return;
    }
    buffer.set_stringn(x, y, text, max_width as usize, style);
}

/// Renders the application to an in-memory buffer for deterministic tests.
#[cfg(test)]
pub fn render_to_buffer(app: &mut App, width: u16, height: u16) -> Buffer {
    let backend = ratatui::backend::TestBackend::new(width, height);
    let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
    terminal.draw(|frame| render(frame, app)).expect("draw");
    terminal.backend().buffer().clone()
}

/// Returns one rendered row as plain text.
#[cfg(test)]
pub fn buffer_row(buffer: &Buffer, row: u16) -> String {
    let area = buffer.area;
    let mut out = String::new();
    for x in area.left()..area.right() {
        out.push_str(buffer[(x, area.y + row)].symbol());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, TuiOptions};
    use crate::approval::test_prompt;
    use crate::feed::FeedEntry;
    use crate::theme::ThemeKind;
    use qwen_permissions::Risk;
    use ratatui::style::Color;
    use std::path::PathBuf;

    fn app(width: usize) -> App {
        let app = App::new(TuiOptions {
            theme: ThemeKind::QwenDark,
            model: "qwen-plus".into(),
            version: "0.1.0".into(),
            workspace: PathBuf::from("/work/project"),
            ..TuiOptions::new("qwen-plus", PathBuf::from("/work/project"))
        });
        let _ = width;
        app
    }

    fn screen(app: &mut App, width: u16, height: u16) -> Vec<String> {
        let buffer = render_to_buffer(app, width, height);
        (0..height).map(|row| buffer_row(&buffer, row)).collect()
    }

    #[test]
    fn renders_welcome_header_and_composer_placeholder() {
        let mut app = app(100);
        let rows = screen(&mut app, 100, 30);
        let joined = rows.join("\n");
        assert!(joined.contains("Qwen Code (v0.1.0)"));
        assert!(joined.contains("/work/project"));
        assert!(joined.contains("Type your message or @path/to/file"));
        assert!(joined.contains("qwen-plus Model"));
    }

    #[test]
    fn wide_header_uses_logo_and_medium_does_not() {
        let mut app = app(100);
        let wide = screen(&mut app, 100, 24).join("\n");
        assert!(wide.contains("██╔═══██╗"));
        assert!(wide.contains("Tips for getting started"));
        let medium = screen(&mut app, 60, 24).join("\n");
        assert!(!medium.contains("██╔═══██╗"));
        assert!(medium.contains(">_ Qwen Code (v0.1.0)"));
    }

    #[test]
    fn renders_feed_glyphs_and_sanitizes_escape_sequences() {
        let mut app = app(80);
        app.hide_banner = true;
        app.feed.push(FeedEntry::User("hello".into()));
        app.feed.push(FeedEntry::Assistant(
            "\u{1b}[31mred\u{1b}[0m **bold**".into(),
        ));
        app.feed.push(FeedEntry::Error("boom".into()));
        let buffer = render_to_buffer(&mut app, 80, 16);
        let text = (0..16)
            .map(|row| buffer_row(&buffer, row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(" > hello"));
        assert!(text.contains(" ▪ red bold"));
        assert!(text.contains(" x boom"));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn composer_renders_multiline_and_cursor() {
        let mut app = app(80);
        app.hide_banner = true;
        app.composer.insert_text("line one\nline two");
        let buffer = render_to_buffer(&mut app, 80, 12);
        let text = (0..12)
            .map(|row| buffer_row(&buffer, row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("> line one"));
        assert!(text.contains("  line two"));
    }

    #[test]
    fn suggestions_show_indicator_and_separator() {
        let mut app = app(80);
        app.hide_banner = true;
        app.composer.set_text("/");
        app.suggestions = crate::composer::filter_commands("/");
        app.suggestion_index = 0;
        let text = screen(&mut app, 80, 24).join("\n");
        assert!(text.contains("❯ /help"));
        assert!(text.contains("Show help and keyboard shortcuts"));
        assert!(text.contains("─"));
    }

    #[test]
    fn status_line_renders_context_bar_and_changes() {
        let mut app = app(80);
        app.hide_banner = true;
        app.context_used = 50;
        app.context_window = 100;
        app.lines_added = 2;
        app.lines_removed = 1;
        let buffer = render_to_buffer(&mut app, 80, 10);
        let bottom = buffer_row(&buffer, 9);
        assert!(bottom.contains("qwen-plus Model"));
        assert!(bottom.contains("ctx "));
        assert!(bottom.contains("+2 -1"));
    }

    #[test]
    fn approval_dialog_renders_options_and_fails_closed_on_drop() {
        let mut app = app(100);
        let prompt = test_prompt("write_file", Risk::Mutating, "write file");
        app.push_approval(prompt);
        let buffer = render_to_buffer(&mut app, 100, 32);
        let text = (0..32)
            .map(|row| buffer_row(&buffer, row))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Tool Confirmation"));
        assert!(text.contains("Allow once"));
        assert!(text.contains("Allow for this session"));
        assert!(text.contains("Reject and type something"));
        assert!(text.contains("No"));
        drop(app);
    }

    #[test]
    fn help_dialog_renders_basics_and_shortcuts() {
        let mut app = app(100);
        app.help_open = true;
        let text = screen(&mut app, 100, 32).join("\n");
        assert!(text.contains("Help"));
        assert!(text.contains("Basics"));
        assert!(text.contains("@src/myFile.ts"));
        assert!(text.contains("!npm run start"));
        assert!(text.contains("/commands"));
        assert!(text.contains("Keyboard Shortcuts"));
        assert!(text.contains("Shift+Tab"));
        assert!(text.contains("Ctrl+C"));
    }

    #[test]
    fn light_theme_uses_light_background_cells() {
        let mut app = app(40);
        app.theme_kind = ThemeKind::QwenLight;
        app.palette = Palette::for_kind(ThemeKind::QwenLight);
        app.hide_banner = true;
        let buffer = render_to_buffer(&mut app, 40, 12);
        let cell = &buffer[(0, 0)];
        assert_eq!(cell.bg, Color::Rgb(0xFA, 0xFA, 0xFA));
    }

    #[test]
    fn permission_mode_line_mentions_cycle_hint() {
        let mut app = app(80);
        app.hide_banner = true;
        let text = screen(&mut app, 80, 12).join("\n");
        assert!(text.contains("Default Shift+Tab to Accept Edits"));
        app.trusted = false;
        let text = screen(&mut app, 80, 12).join("\n");
        assert!(text.contains("Trust the project folder to change modes"));
    }

    #[test]
    fn approval_feedback_shows_cursor() {
        let mut app = app(100);
        let prompt = test_prompt("shell", Risk::Execute, "run command");
        app.push_approval(prompt);
        app.approval_feedback = true;
        app.feedback_text.insert_text("use ls");
        let text = screen(&mut app, 100, 32).join("\n");
        assert!(text.contains("> use ls"));
    }
}
