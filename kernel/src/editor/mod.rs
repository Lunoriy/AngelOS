//! ANGEL EDIT — the text buffer and the screen model behind `edit <file>`.
//!
//! This module is the editor without a console: a list of lines, a cursor, the
//! view window and the three screen lines (text, status, help). It has no
//! kernel dependency, so `tests/editor.rs` compiles it on the host and drives
//! every key through the same code the shell runs.
//!
//! The one rule that shapes the data: the buffer keeps the file's bytes, not
//! its display form. A tab stays a tab byte and is expanded only while
//! rendering, so saving a file never rewrites a character the user did not
//! touch.
//!
//! Limits of this version, stated once here because the documentation repeats
//! them: ASCII only (a byte outside printable ASCII is drawn as `?` and saved
//! unchanged), no undo, no search, no syntax highlight, one file at a time.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Columns a tab occupies, and the width of the spaces a Tab key inserts.
pub const TAB_WIDTH: usize = 4;

/// The help line, printed on the last screen row.
pub const HELP_LINE: &str = "^S save   ^Q quit   Tab: 4 spaces   PgUp/PgDn page   Home/End line";

/// One key the editor understands. The platform module decodes console bytes
/// into this enum; a test builds it directly.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// A printable ASCII byte, inserted at the cursor.
    Char(u8),
    Enter,
    Backspace,
    Delete,
    Tab,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Save,
    Quit,
}

/// What the caller must do after a key.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    /// Redraw and read the next key.
    Idle,
    /// Write the buffer through the VFS, then redraw.
    Save,
    /// Leave the editor.
    Quit,
}

/// The file content and the cursor inside it.
///
/// `line` and `column` are indexes into `lines`; `column` counts bytes, which
/// equals characters for ASCII. `goal` is the column a vertical move aims for,
/// so going down over a short line and up again returns to the long column.
pub struct Buffer {
    lines: Vec<Vec<u8>>,
    line: usize,
    column: usize,
    goal: usize,
    dirty: bool,
}

impl Buffer {
    /// Split a file into lines. `\r\n` and `\n` both end a line and `\r` is
    /// dropped, so a saved file always uses `\n`.
    pub fn from_bytes(content: &[u8]) -> Buffer {
        let mut lines: Vec<Vec<u8>> = Vec::new();
        let mut current: Vec<u8> = Vec::new();
        for byte in content {
            match byte {
                b'\n' => {
                    lines.push(current);
                    current = Vec::new();
                }
                b'\r' => {}
                _ => current.push(*byte),
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Buffer {
            lines,
            line: 0,
            column: 0,
            goal: 0,
            dirty: false,
        }
    }

    /// The file as it would be written: lines joined with `\n` and a final
    /// newline, except for an empty buffer, which stays empty.
    pub fn text(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (index, line) in self.lines.iter().enumerate() {
            if index > 0 {
                out.push(b'\n');
            }
            out.extend_from_slice(line);
        }
        if !self.is_empty() {
            out.push(b'\n');
        }
        out
    }

    fn is_empty(&self) -> bool {
        self.lines.len() == 1 && self.lines[0].is_empty()
    }

    pub fn line(&self) -> usize {
        self.line
    }

    pub fn column(&self) -> usize {
        self.column
    }

    pub fn line_count(&self) -> usize {
        self.lines.len()
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// Line at `index`, or an empty line for an index past the end.
    pub fn line_at(&self, index: usize) -> &[u8] {
        self.lines
            .get(index)
            .map(|line| line.as_slice())
            .unwrap_or(&[])
    }

    /// Insert one printable byte at the cursor.
    pub fn insert(&mut self, byte: u8) {
        let column = self.column.min(self.lines[self.line].len());
        self.lines[self.line].insert(column, byte);
        self.column = column + 1;
        self.goal = self.column;
        self.dirty = true;
    }

    /// Insert the spaces a Tab key stands for.
    pub fn insert_tab(&mut self) {
        for _ in 0..TAB_WIDTH {
            self.insert(b' ');
        }
    }

    /// Split the current line at the cursor and start the new line above the
    /// cursor's tail.
    pub fn split_line(&mut self) {
        let column = self.column.min(self.lines[self.line].len());
        let tail = self.lines[self.line].split_off(column);
        self.lines.insert(self.line + 1, tail);
        self.line += 1;
        self.column = 0;
        self.goal = 0;
        self.dirty = true;
    }

    /// Delete the byte left of the cursor. At the start of a line the line is
    /// joined to the one above and the cursor lands on the join.
    pub fn backspace(&mut self) {
        if self.column > 0 {
            self.lines[self.line].remove(self.column - 1);
            self.column -= 1;
            self.dirty = true;
        } else if self.line > 0 {
            let current = self.lines.remove(self.line);
            self.line -= 1;
            let previous = &mut self.lines[self.line];
            self.column = previous.len();
            previous.extend_from_slice(&current);
            self.dirty = true;
        }
        self.goal = self.column;
    }

    /// Delete the byte under the cursor. At the end of a line the next line is
    /// joined onto this one.
    pub fn delete(&mut self) {
        if self.column < self.lines[self.line].len() {
            self.lines[self.line].remove(self.column);
            self.dirty = true;
        } else if self.line + 1 < self.lines.len() {
            let next = self.lines.remove(self.line + 1);
            self.lines[self.line].extend_from_slice(&next);
            self.dirty = true;
        }
    }

    pub fn move_left(&mut self) {
        if self.column > 0 {
            self.column -= 1;
        } else if self.line > 0 {
            self.line -= 1;
            self.column = self.lines[self.line].len();
        }
        self.goal = self.column;
    }

    pub fn move_right(&mut self) {
        if self.column < self.lines[self.line].len() {
            self.column += 1;
        } else if self.line + 1 < self.lines.len() {
            self.line += 1;
            self.column = 0;
        }
        self.goal = self.column;
    }

    /// Up one line, keeping the column the cursor aimed for.
    pub fn move_up(&mut self) {
        self.move_vertical(false);
    }

    /// Down one line, keeping the column the cursor aimed for.
    pub fn move_down(&mut self) {
        self.move_vertical(true);
    }

    fn move_vertical(&mut self, down: bool) {
        if down {
            if self.line + 1 >= self.lines.len() {
                return;
            }
            self.line += 1;
        } else {
            if self.line == 0 {
                return;
            }
            self.line -= 1;
        }
        self.column = self.goal.min(self.lines[self.line].len());
    }

    /// Up or down by `height` lines, for PageUp and PageDown.
    pub fn page(&mut self, down: bool, height: usize) {
        let steps = height.max(1);
        let last = self.lines.len() - 1;
        if down {
            self.line = self.line.saturating_add(steps).min(last);
        } else {
            self.line = self.line.saturating_sub(steps);
        }
        self.column = self.goal.min(self.lines[self.line].len());
    }

    pub fn home(&mut self) {
        self.column = 0;
        self.goal = 0;
    }

    pub fn end(&mut self) {
        self.column = self.lines[self.line].len();
        self.goal = self.column;
    }

    pub fn move_to(&mut self, line: usize, column: usize) {
        self.line = line.min(self.lines.len() - 1);
        self.column = column.min(self.lines[self.line].len());
        self.goal = self.column;
    }
}

/// The editor screen: buffer, view window, file name and the read-only flag.
pub struct Editor {
    name: String,
    buffer: Buffer,
    rows: usize,
    columns: usize,
    top: usize,
    left: usize,
    readonly: bool,
    message: String,
    confirming: bool,
}

impl Editor {
    /// Build an editor for `name` over `content`. `rows` counts every screen
    /// row, including the status and help rows.
    pub fn new(name: &str, content: &[u8], rows: usize, columns: usize, readonly: bool) -> Editor {
        let mut editor = Editor {
            name: String::from(name),
            buffer: Buffer::from_bytes(content),
            rows: rows.max(3),
            columns: columns.max(1),
            top: 0,
            left: 0,
            readonly,
            message: String::new(),
            confirming: false,
        };
        if readonly {
            editor.message = String::from("read only: Ctrl-S cannot save this file");
        }
        editor
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn set_message(&mut self, text: &str) {
        self.message.clear();
        self.message.push_str(text);
    }

    pub fn resize(&mut self, rows: usize, columns: usize) {
        self.rows = rows.max(3);
        self.columns = columns.max(1);
        self.sync_view();
    }

    pub fn point(&mut self, row: usize, column: usize) {
        self.buffer.move_to(self.top.saturating_add(row), self.left.saturating_add(column));
        self.sync_view();
    }

    /// Rows left for file text: everything except the status and help rows.
    pub fn text_rows(&self) -> usize {
        self.rows.saturating_sub(2).max(1)
    }

    /// First line on screen and first display column on screen.
    pub fn view(&self) -> (usize, usize) {
        (self.top, self.left)
    }

    /// Handle one key and report what the caller must do next.
    pub fn key(&mut self, key: Key) -> Outcome {
        if self.confirming {
            self.confirming = false;
            self.message.clear();
            if key == Key::Char(b'y') || key == Key::Char(b'Y') {
                return Outcome::Quit;
            }
            return Outcome::Idle;
        }
        // A read-only file cannot be changed in memory either: an edit that can
        // never be written is work the user would lose.
        if self.readonly && is_edit(key) {
            self.message.clear();
            self.message.push_str("read only: editing is off");
            return Outcome::Idle;
        }
        let text_rows = self.text_rows();
        match key {
            Key::Save => return Outcome::Save,
            Key::Quit => {
                if self.buffer.dirty() {
                    self.confirming = true;
                    self.message.clear();
                    self.message.push_str(
                        "Unsaved changes. Press y to quit, any other key to keep editing.",
                    );
                    return Outcome::Idle;
                }
                return Outcome::Quit;
            }
            Key::Char(byte) => self.buffer.insert(byte),
            Key::Tab => self.buffer.insert_tab(),
            Key::Enter => self.buffer.split_line(),
            Key::Backspace => self.buffer.backspace(),
            Key::Delete => self.buffer.delete(),
            Key::Left => {
                self.buffer.move_left();
                self.message.clear();
            }
            Key::Right => {
                self.buffer.move_right();
                self.message.clear();
            }
            Key::Up => {
                self.buffer.move_up();
                self.message.clear();
            }
            Key::Down => {
                self.buffer.move_down();
                self.message.clear();
            }
            Key::Home => {
                self.buffer.home();
                self.message.clear();
            }
            Key::End => {
                self.buffer.end();
                self.message.clear();
            }
            Key::PageUp => {
                self.buffer.page(false, text_rows);
                self.message.clear();
            }
            Key::PageDown => {
                self.buffer.page(true, text_rows);
                self.message.clear();
            }
        }
        if is_edit(key) {
            self.message.clear();
        }
        self.sync_view();
        Outcome::Idle
    }

    /// Write the buffer through `write` and report whether the file changed.
    ///
    /// A read-only editor refuses before it calls `write`, and a failed write
    /// leaves the buffer dirty: the editor never pretends that a save happened.
    pub fn save_with<F>(&mut self, mut write: F) -> bool
    where
        F: FnMut(&[u8]) -> Result<(), &'static str>,
    {
        if self.readonly {
            self.message.clear();
            self.message.push_str("read only: nothing saved");
            return false;
        }
        let bytes = self.buffer.text();
        match write(&bytes) {
            Ok(()) => {
                self.buffer.dirty = false;
                self.message.clear();
                self.message
                    .push_str(&format!("saved {} bytes", bytes.len()));
                true
            }
            Err(error) => {
                self.message.clear();
                self.message.push_str(&format!("save failed: {}", error));
                false
            }
        }
    }

    /// Keep the cursor inside the view: scroll the window and the horizontal
    /// offset until the cursor is visible.
    fn sync_view(&mut self) {
        let height = self.text_rows();
        let width = self.columns.max(1);
        if self.buffer.line() < self.top {
            self.top = self.buffer.line();
        }
        if self.buffer.line() >= self.top + height {
            self.top = self.buffer.line() + 1 - height;
        }
        if self.top + height > self.buffer.line_count() {
            self.top = self.buffer.line_count().saturating_sub(height);
        }
        let display = self.display_column();
        if display < self.left {
            self.left = display;
        }
        if display + 1 > self.left + width {
            self.left = display + 1 - width;
        }
        if self.left > display {
            self.left = display;
        }
    }

    /// Display column of the cursor: tabs expanded, so it matches the screen.
    pub fn display_column(&self) -> usize {
        let line = self.buffer.line_at(self.buffer.line());
        let limit = self.buffer.column().min(line.len());
        let mut display = 0usize;
        for byte in &line[..limit] {
            if *byte == b'\t' {
                display = (display / TAB_WIDTH + 1) * TAB_WIDTH;
            } else {
                display += 1;
            }
        }
        display
    }

    /// Screen row and column of the cursor, both zero based.
    pub fn screen_cursor(&self) -> (usize, usize) {
        let row = self.buffer.line().saturating_sub(self.top);
        let column = self.display_column().saturating_sub(self.left);
        let last_row = self.text_rows().saturating_sub(1);
        (
            row.min(last_row),
            column.min(self.columns.saturating_sub(1)),
        )
    }

    /// Every screen row as text: the file text, then the status row, then the
    /// help row. Every row is at most `columns` bytes, so the console never
    /// wraps it.
    pub fn render(&mut self, out: &mut Vec<String>) {
        out.clear();
        let width = self.columns.max(1);
        for index in 0..self.text_rows() {
            let line = self.buffer.line_at(self.top + index);
            out.push(render_line(line, self.left, width));
        }
        out.push(self.status_line());
        out.push(clip(HELP_LINE, width));
    }

    /// File name, line and column, the read-only flag, the dirty mark and the
    /// last message, in one row.
    pub fn status_line(&self) -> String {
        let mut text = String::new();
        text.push(' ');
        text.push_str(&self.name);
        if self.buffer.dirty() {
            text.push_str(" *");
        }
        text.push_str(&format!(
            "  line {}:{} of {}",
            self.buffer.line() + 1,
            self.display_column() + 1,
            self.buffer.line_count()
        ));
        if self.readonly {
            text.push_str("  [read only]");
        }
        if !self.message.is_empty() {
            text.push_str("  ");
            text.push_str(&self.message);
        }
        clip(&text, self.columns.max(1))
    }
}

/// Keys that change the buffer.
fn is_edit(key: Key) -> bool {
    matches!(
        key,
        Key::Char(_) | Key::Tab | Key::Enter | Key::Backspace | Key::Delete
    )
}

/// One buffer line as it appears on screen: tabs expanded, bytes the font has
/// no glyph for drawn as `?`, clipped to `width` columns after `left`.
fn render_line(line: &[u8], left: usize, width: usize) -> String {
    let mut out = String::new();
    let mut display = 0usize;
    for byte in line {
        let advance = if *byte == b'\t' {
            (display / TAB_WIDTH + 1) * TAB_WIDTH - display
        } else {
            1
        };
        for _ in 0..advance {
            if display >= left && out.len() < width {
                let ch = if *byte == b'\t' {
                    ' '
                } else if (0x20..=0x7E).contains(byte) {
                    *byte as char
                } else {
                    '?'
                };
                out.push(ch);
            }
            display += 1;
        }
        if out.len() >= width {
            break;
        }
    }
    out
}

/// The console side of the editor. It is left out of the host test build, where
/// no console, no VFS and no keyboard exist.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod platform;

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod desktop;

/// Cut a string to `width` bytes on a character boundary.
fn clip(text: &str, width: usize) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        if out.len() + ch.len_utf8() > width {
            break;
        }
        out.push(ch);
    }
    out
}
