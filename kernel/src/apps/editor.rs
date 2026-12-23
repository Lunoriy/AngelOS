//! Text editor: line numbers, selection, search, undo.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{volume, Key, Reply, WindowApp};
use crate::gfx::icons::Icon;
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

const TOOLBAR: i32 = 48;
const FOOTER: i32 = 28;
const LINE: i32 = font::MONO_HEIGHT;
const TAB: usize = 4;
const MAX_UNDO: usize = 40;
/// Undo keeps whole copies, so very large files go without it.
const UNDO_BYTES: usize = 512 * 1024;

type Position = (usize, usize);

enum Prompt { SaveAs(String), Find(String) }

/// Kind of the last edit: a run of typed letters is one undo step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Edit { None, Typing, Other }

pub struct Editor {
    path: Option<String>,
    lines: Vec<Vec<u8>>,
    /// Line and byte column.
    cursor: Position,
    /// Other end of the selection.
    anchor: Option<Position>,
    top: usize,
    left: usize,
    modified: bool,
    read_only: bool,
    prompt: Option<Prompt>,
    find: String,
    status: String,
    undo: Vec<(Vec<Vec<u8>>, Position)>,
    redo: Vec<(Vec<Vec<u8>>, Position)>,
    last: Edit,
    clipboard: Vec<u8>,
    warned: bool,
    size: (i32, i32),
}

impl Editor {
    pub fn new(path: Option<String>) -> Self {
        let mut editor = Self { path: None, lines: vec![Vec::new()], cursor: (0, 0), anchor: None, top: 0, left: 0,
            modified: false, read_only: false, prompt: None, find: String::new(), status: String::new(),
            undo: Vec::new(), redo: Vec::new(), last: Edit::None, clipboard: Vec::new(), warned: false, size: (0, 0) };
        if let Some(path) = path {
            match volume::load(&path) {
                Ok(bytes) if bytes.contains(&0) => {
                    // A binary file is shown as a hex dump and never written back.
                    editor.read_only = true;
                    editor.status = String::from("Binary file, read only");
                    editor.lines = bytes.chunks(16).take(4096).enumerate().map(|(row, chunk)| {
                        let mut line = format!("{:06x}  ", row * 16).into_bytes();
                        for index in 0..16 {
                            match chunk.get(index) {
                                Some(byte) => line.extend(format!("{:02x} ", byte).bytes()),
                                None => line.extend(b"   "),
                            }
                        }
                        line.push(b' ');
                        line.extend(chunk.iter().map(|byte| if (32..127).contains(byte) { *byte } else { b'.' }));
                        line
                    }).collect();
                }
                Ok(bytes) => editor.lines = bytes.split(|byte| *byte == b'\n')
                    .map(|line| line.strip_suffix(b"\r").unwrap_or(line).to_vec()).collect(),
                Err(error) => editor.status = error,
            }
            if editor.lines.is_empty() { editor.lines.push(Vec::new()); }
            editor.path = Some(path);
        }
        editor
    }

    fn name(&self) -> &str { self.path.as_deref().map_or("Untitled", files_view::leaf) }

    fn body(&self) -> Rect { Rect::new(0, TOOLBAR, self.size.0, self.size.1 - TOOLBAR - FOOTER) }

    fn gutter(&self) -> i32 {
        let digits = format!("{}", self.lines.len()).len().max(3) as i32;
        digits * font::MONO_WIDTH + 24
    }

    fn rows(&self) -> usize { ((self.body().height - 8) / LINE).max(1) as usize }
    fn columns(&self) -> usize { ((self.size.0 - self.gutter() - 20) / font::MONO_WIDTH).max(1) as usize }

    /// Screen column of a byte column: a tab goes to the next stop.
    fn display(line: &[u8], column: usize) -> usize {
        line[..column.min(line.len())].iter()
            .fold(0, |at, byte| if *byte == b'\t' { (at / TAB + 1) * TAB } else { at + 1 })
    }

    fn byte_column(line: &[u8], wanted: usize) -> usize {
        (0..=line.len()).take_while(|column| Self::display(line, *column) <= wanted).last().unwrap_or(0)
    }

    fn reveal(&mut self) {
        let (rows, columns) = (self.rows(), self.columns());
        let (row, column) = self.cursor;
        self.top = self.top.clamp((row + 1).saturating_sub(rows), row);
        let shown = Self::display(&self.lines[row], column);
        self.left = self.left.clamp((shown + 1).saturating_sub(columns), shown);
    }

    fn selection(&self) -> Option<(Position, Position)> {
        self.anchor.filter(|anchor| *anchor != self.cursor)
            .map(|anchor| (anchor.min(self.cursor), anchor.max(self.cursor)))
    }

    fn remember(&mut self, edit: Edit) {
        if edit != Edit::Typing || self.last != Edit::Typing {
            if self.lines.iter().map(|line| line.len() + 1).sum::<usize>() <= UNDO_BYTES {
                if self.undo.len() == MAX_UNDO { self.undo.remove(0); }
                self.undo.push((self.lines.clone(), self.cursor));
            }
            self.redo.clear();
        }
        self.last = edit;
        self.modified = true;
        self.warned = false;
    }

    fn step_back(&mut self, forward: bool) {
        let (from, to) = if forward { (&mut self.redo, &mut self.undo) } else { (&mut self.undo, &mut self.redo) };
        let Some((lines, cursor)) = from.pop() else { return; };
        to.push((core::mem::replace(&mut self.lines, lines), self.cursor));
        self.cursor = cursor;
        self.anchor = None;
        self.last = Edit::None;
        self.modified = true;
    }

    fn cut_selection(&mut self) -> bool {
        let Some((from, to)) = self.selection() else { self.anchor = None; return false; };
        let tail = self.lines[to.0].split_off(to.1);
        self.lines[from.0].truncate(from.1);
        self.lines[from.0].extend(tail);
        self.lines.drain(from.0 + 1..to.0 + 1);
        self.cursor = from;
        self.anchor = None;
        true
    }

    fn selected_text(&self) -> Option<Vec<u8>> {
        let (from, to) = self.selection()?;
        let mut out = Vec::new();
        for row in from.0..=to.0 {
            let line = &self.lines[row];
            let start = if row == from.0 { from.1 } else { 0 };
            let end = if row == to.0 { to.1 } else { line.len() };
            out.extend(&line[start..end]);
            if row != to.0 { out.push(b'\n'); }
        }
        Some(out)
    }

    fn insert(&mut self, text: &[u8]) {
        for byte in text {
            let (row, column) = self.cursor;
            if *byte == b'\n' {
                let tail = self.lines[row].split_off(column);
                self.lines.insert(row + 1, tail);
                self.cursor = (row + 1, 0);
            } else {
                self.lines[row].insert(column, *byte);
                self.cursor.1 += 1;
            }
        }
    }

    fn copy(&mut self, cut: bool) {
        let row = self.cursor.0;
        // Without a selection the whole line is meant.
        self.clipboard = self.selected_text().unwrap_or_else(|| {
            let mut line = self.lines[row].clone();
            line.push(b'\n');
            line
        });
        if !cut || self.read_only { return; }
        self.remember(Edit::Other);
        if !self.cut_selection() {
            if self.lines.len() > 1 { self.lines.remove(row); } else { self.lines[0].clear(); }
            self.cursor = (row.min(self.lines.len() - 1), 0);
        }
    }

    fn save(&mut self) {
        if self.read_only { return; }
        let Some(path) = self.path.clone() else {
            self.prompt = Some(Prompt::SaveAs(files_view::join(&volume::home(), "note.txt")));
            return;
        };
        let bytes = self.lines.join(&b'\n');
        self.status = match volume::save(&path, &bytes) {
            Ok(()) => { self.modified = false; format!("Saved {} bytes", bytes.len()) }
            Err(error) => format!("Not saved: {}", error),
        };
    }

    fn find_next(&mut self) {
        let needle = self.find.as_bytes().to_ascii_lowercase();
        if needle.is_empty() { return; }
        let count = self.lines.len();
        for step in 0..=count {
            let row = (self.cursor.0 + step) % count;
            let from = if step == 0 { self.cursor.1 } else { 0 };
            let line = &self.lines[row];
            let hit = line.get(from..).and_then(|rest| rest.windows(needle.len())
                .position(|part| part.eq_ignore_ascii_case(&needle)));
            if let Some(at) = hit {
                self.anchor = Some((row, from + at));
                self.cursor = (row, from + at + needle.len());
                self.status.clear();
                self.reveal();
                return;
            }
        }
        self.status = format!("\"{}\" was not found", self.find);
    }

    fn move_to(&mut self, position: Position) {
        self.anchor = None;
        self.last = Edit::None;
        let row = position.0.min(self.lines.len() - 1);
        self.cursor = (row, position.1.min(self.lines[row].len()));
    }

    /// Up and down keep the column on the screen.
    fn vertical(&mut self, delta: isize) {
        let (row, column) = self.cursor;
        let wanted = Self::display(&self.lines[row], column);
        let next = row.saturating_add_signed(delta).min(self.lines.len() - 1);
        self.move_to((next, Self::byte_column(&self.lines[next], wanted)));
    }

    fn position_at(&self, x: i32, y: i32) -> Position {
        let row = (self.top as i32 + (y - TOOLBAR - 4).div_euclid(LINE)).clamp(0, self.lines.len() as i32 - 1) as usize;
        let column = (x - self.gutter() + font::MONO_WIDTH / 2).div_euclid(font::MONO_WIDTH) + self.left as i32;
        (row, Self::byte_column(&self.lines[row], column.max(0) as usize))
    }

    fn tool(&self, index: i32) -> Rect { Rect::new(self.size.0 - 10 - (4 - index) * 40 + 4, 8, 36, 32) }

    fn prompt_key(&mut self, key: Key) -> Reply {
        let Some(prompt) = &mut self.prompt else { return Reply::Idle; };
        let text = match prompt { Prompt::SaveAs(text) | Prompt::Find(text) => text };
        match key {
            Key::Escape => self.prompt = None,
            Key::Backspace => { text.pop(); }
            Key::Char(byte @ b' '..=b'~') if text.len() < 200 => text.push(byte as char),
            Key::Enter => match self.prompt.take() {
                Some(Prompt::SaveAs(path)) => {
                    let path = if path.starts_with('/') { path } else { files_view::join(&volume::home(), &path) };
                    self.path = Some(path);
                    self.save();
                    // A path that cannot be written is not the file's name.
                    if self.modified { self.path = None; }
                }
                Some(Prompt::Find(text)) => { self.find = text; self.find_next(); }
                None => {}
            },
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }
}

impl WindowApp for Editor {
    fn title(&self) -> String {
        format!("{}{} - Editor", self.name(), if self.modified { " *" } else { "" })
    }

    fn paint(&mut self, surface: &mut Surface, focused: bool) {
        let resized = self.size != (surface.width, surface.height);
        self.size = (surface.width, surface.height);
        if resized { self.reveal(); }
        let (ui, small, mono) = (font::ui(), font::small(), font::mono());
        let bar = Rect::new(12, 6, self.tool(0).x - 24, 36);
        match &self.prompt {
            Some(Prompt::SaveAs(text)) => widgets::field(surface, bar, Some(Icon::Save), text, "Path", true),
            Some(Prompt::Find(text)) => widgets::field(surface, bar, Some(Icon::Search), text, "Find", true),
            None => {
                widgets::line(surface, ui, Rect::new(bar.x + 6, bar.y, bar.width, bar.height),
                    self.path.as_deref().unwrap_or("New file"), tokens::SECONDARY);
            }
        }
        for (index, icon) in [Icon::ChevronLeft, Icon::ChevronRight, Icon::Search, Icon::Save].into_iter().enumerate() {
            let look = if index == 3 && self.modified { Look::Active } else { Look::Normal };
            widgets::icon_button(surface, self.tool(index as i32), icon, "", look);
        }
        let body = self.body();
        let gutter = self.gutter();
        surface.fill_rect(body, 0x6000_0000);
        surface.fill_rect(Rect::new(0, body.y, gutter - 10, body.height), 0x0AFF_FFFF);
        surface.fill_rect(Rect::new(0, body.y, body.width, 1), tokens::HAIRLINE);
        let clip = Rect::new(gutter - 2, body.y, body.width - gutter - 10, body.height);
        let selection = self.selection();
        let columns = self.columns();
        for offset in 0..self.rows() {
            let row = self.top + offset;
            let Some(line) = self.lines.get(row) else { break; };
            let y = body.y + 4 + offset as i32 * LINE;
            let current = row == self.cursor.0;
            if current && selection.is_none() {
                surface.fill_rect(Rect::new(gutter - 10, y, body.width - gutter + 10, LINE), 0x0CFF_FFFF);
            }
            font::draw_right(surface, mono, gutter - 18, y, &format!("{}", row + 1),
                if current { tokens::PRIMARY } else { tokens::DISABLED });
            let at = |column: usize| gutter + (column as i32 - self.left as i32) * font::MONO_WIDTH;
            if let Some((from, to)) = selection.filter(|(from, to)| (from.0..=to.0).contains(&row)) {
                let start = if row == from.0 { Self::display(line, from.1) } else { 0 };
                // A selected line end shows as one more cell.
                let end = if row == to.0 { Self::display(line, to.1) } else { Self::display(line, line.len()) + 1 };
                surface.fill_rect(Rect::new(at(start), y, (end - start) as i32 * font::MONO_WIDTH, LINE).intersect(&clip), 0xFF50_5050);
            }
            let mut column = 0;
            for byte in line {
                if column >= self.left + columns + 1 { break; }
                if *byte == b'\t' { column = (column / TAB + 1) * TAB; continue; }
                if column >= self.left {
                    let shown = if (32..127).contains(byte) { *byte } else { b'?' };
                    font::draw_byte(surface, mono, at(column), y, shown, tokens::PRIMARY, clip);
                }
                column += 1;
            }
            if current && focused && self.prompt.is_none() {
                surface.fill_rect(Rect::new(at(Self::display(line, self.cursor.1)), y + 1, 2, LINE - 2).intersect(&clip), tokens::FOCUS);
            }
        }
        widgets::scrollbar(surface, Rect::new(body.x, body.y + 2, body.width, body.height - 4), self.top, self.rows(), self.lines.len());
        let foot = surface.height - FOOTER;
        surface.fill_rect(Rect::new(0, foot, surface.width, 1), tokens::HAIRLINE);
        let position = format!("Line {}, column {}", self.cursor.0 + 1, self.cursor.1 + 1);
        font::draw_right(surface, small, surface.width - 16, foot + 5, &position, tokens::SECONDARY);
        let words: usize = if self.lines.len() < 2000 {
            self.lines.iter().map(|line| line.split(|byte| byte.is_ascii_whitespace()).filter(|word| !word.is_empty()).count()).sum()
        } else { 0 };
        let info = if self.status.is_empty() { format!("{} lines, {} words", self.lines.len(), words) } else { self.status.clone() };
        widgets::line(surface, small, Rect::new(16, foot, surface.width - 220, FOOTER), &info, tokens::SECONDARY);
    }

    fn key(&mut self, key: Key) -> Reply {
        if self.prompt.is_some() { return self.prompt_key(key); }
        self.status.clear();
        let (row, column) = self.cursor;
        let length = self.lines[row].len();
        match key {
            Key::Up => self.vertical(-1),
            Key::Down => self.vertical(1),
            Key::PageUp => self.vertical(-(self.rows() as isize)),
            Key::PageDown => self.vertical(self.rows() as isize),
            Key::Left => self.move_to(if column > 0 { (row, column - 1) } else if row > 0 { (row - 1, usize::MAX) } else { (0, 0) }),
            Key::Right => self.move_to(if column < length { (row, column + 1) } else if row + 1 < self.lines.len() { (row + 1, 0) } else { (row, length) }),
            Key::Home => self.move_to((row, 0)),
            Key::End => self.move_to((row, length)),
            Key::Escape => self.anchor = None,
            Key::Ctrl(b's') => self.save(),
            Key::Ctrl(b'f') => self.prompt = Some(Prompt::Find(self.find.clone())),
            Key::Ctrl(b'g') | Key::Function(3) => self.find_next(),
            Key::Ctrl(b'c') => self.copy(false),
            Key::Ctrl(b'a') => {
                self.anchor = Some((0, 0));
                let last = self.lines.len() - 1;
                self.cursor = (last, self.lines[last].len());
            }
            _ if self.read_only => return Reply::Idle,
            Key::Ctrl(b'x') => self.copy(true),
            Key::Ctrl(b'z') => self.step_back(false),
            Key::Ctrl(b'y') => self.step_back(true),
            Key::Ctrl(b'v') => {
                self.remember(Edit::Other);
                self.cut_selection();
                let text = self.clipboard.clone();
                self.insert(&text);
            }
            Key::Enter => {
                self.remember(Edit::Other);
                self.cut_selection();
                // The new line starts at the indent of this one.
                let row = self.cursor.0;
                let indent: Vec<u8> = self.lines[row][..self.cursor.1].iter().copied()
                    .take_while(|byte| matches!(byte, b' ' | b'\t')).collect();
                self.insert(b"\n");
                self.insert(&indent);
            }
            Key::Tab => { self.remember(Edit::Other); self.cut_selection(); self.insert(b"    "); }
            Key::Backspace | Key::Delete => {
                if self.selection().is_none() {
                    let edge = if key == Key::Backspace { (row, column) == (0, 0) }
                        else { row + 1 == self.lines.len() && column == length };
                    if edge { return Reply::Idle; }
                }
                self.remember(Edit::Other);
                if !self.cut_selection() {
                    let (row, column) = if key == Key::Delete { (row, column) }
                        else if column > 0 { (row, column - 1) }
                        else { (row - 1, self.lines[row - 1].len()) };
                    if column < self.lines[row].len() { self.lines[row].remove(column); }
                    else { let next = self.lines.remove(row + 1); self.lines[row].extend(next); }
                    self.cursor = (row, column);
                }
            }
            Key::Char(byte) => {
                self.remember(if byte == b' ' || self.selection().is_some() { Edit::Other } else { Edit::Typing });
                self.cut_selection();
                self.insert(&[byte]);
            }
            _ => return Reply::Idle,
        }
        self.reveal();
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, double: bool) -> Reply {
        for index in 0..4 {
            if self.tool(index).contains(x, y) {
                match index {
                    0 => self.step_back(false),
                    1 => self.step_back(true),
                    2 => self.prompt = Some(Prompt::Find(self.find.clone())),
                    _ => self.save(),
                }
                self.reveal();
                return Reply::Redraw;
            }
        }
        if !self.body().contains(x, y) { return Reply::Idle; }
        self.last = Edit::None;
        let (row, column) = self.position_at(x, y);
        self.cursor = (row, column);
        self.anchor = Some(self.cursor);
        if double {
            let word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
            let line = &self.lines[row];
            let start = line[..column].iter().rev().take_while(|byte| word(byte)).count();
            let end = line[column..].iter().take_while(|byte| word(byte)).count();
            self.anchor = Some((row, column - start));
            self.cursor = (row, column + end);
        }
        Reply::Redraw
    }

    fn drag(&mut self, x: i32, y: i32) -> Reply {
        if self.anchor.is_none() { return Reply::Idle; }
        let position = self.position_at(x, y);
        if position == self.cursor { return Reply::Idle; }
        self.cursor = position;
        self.reveal();
        Reply::Redraw
    }

    fn wheel(&mut self, delta: i32) -> Reply {
        let limit = self.lines.len().saturating_sub(self.rows()) as i32;
        let next = (self.top as i32 - delta * 3).clamp(0, limit) as usize;
        Reply::redraw(core::mem::replace(&mut self.top, next) != next)
    }

    fn may_close(&mut self) -> bool {
        if !self.modified || self.warned { return true; }
        self.warned = true;
        self.status = String::from("Not saved. Close again to discard, or press Ctrl+S");
        false
    }
}
