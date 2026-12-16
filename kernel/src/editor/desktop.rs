use alloc::string::String;
use alloc::vec::Vec;

use super::{Editor, Key, Outcome};
use crate::gfx::{self, Rect, Surface};
use crate::{store, users, vfs};

pub struct Session {
    editor: Editor,
    path: String,
    escape: u8,
    new_file: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action { None, Close }

impl Session {
    pub fn open(path: &str, rect: Rect) -> Result<Self, &'static str> {
        let creds = users::shell_credentials();
        let (content, new_file) = match vfs::read_file_as(path, creds) {
            Ok(content) => (content, false),
            Err(error) if error.message == "file does not exist" => (Vec::new(), true),
            Err(error) => return Err(error.message),
        };
        let readonly = !new_file && !vfs::writable_as(path, creds);
        Ok(Self { editor: Editor::new(path, &content,
            ((rect.height - 16) / 16).max(3) as usize,
            ((rect.width - 16) / 8).max(1) as usize, readonly),
            path: String::from(path), escape: 0, new_file })
    }

    pub fn paint(&mut self, surface: &mut Surface, rect: Rect, alpha: u8, radius: i32) {
        self.editor.resize(((rect.height - 16) / 16).max(3) as usize,
            ((rect.width - 16) / 8).max(1) as usize);
        gfx::widget::glass(surface, radius, alpha);
        let mut rows = Vec::new();
        self.editor.render(&mut rows);
        let count = rows.len();
        for (index, row) in rows.iter().enumerate() {
            let ink = if index + 2 >= count { gfx::tokens::SECONDARY }
                else { gfx::tokens::PRIMARY };
            gfx::widget::text(surface, 8, 8 + index as i32 * 16, row, ink);
        }
        let (row, column) = self.editor.screen_cursor();
        surface.fill_rect(Rect::new(8 + column as i32 * 8, 8 + row as i32 * 16,
            1, 16), gfx::tokens::FOCUS);
    }

    pub fn click(&mut self, rect: Rect, x: i32, y: i32) -> bool {
        let column = (x - rect.x - 8) / 8;
        let row = (y - rect.y - 8) / 16;
        if column < 0 || row < 0 || y >= rect.bottom() - 32 { return false; }
        self.editor.point(row as usize, column as usize);
        true
    }

    pub fn key(&mut self, byte: u8) -> Action {
        let key = match (self.escape, byte) {
            (1, b'[') => { self.escape = 2; return Action::None; }
            (2, b'A') => Some(Key::Up),
            (2, b'B') => Some(Key::Down),
            (2, b'C') => Some(Key::Right),
            (2, b'D') => Some(Key::Left),
            (2, b'H') => Some(Key::Home),
            (2, b'F') => Some(Key::End),
            (2, b'5') => { self.escape = 3; return Action::None; }
            (2, b'6') => { self.escape = 4; return Action::None; }
            (3, b'~') => Some(Key::PageUp),
            (4, b'~') => Some(Key::PageDown),
            (1..=4, _) => None,
            (0, 0x1b) => { self.escape = 1; return Action::None; }
            (0, b'\r' | b'\n') => Some(Key::Enter),
            (0, 0x7f | 0x08) => Some(Key::Backspace),
            (0, 0x09) => Some(Key::Tab),
            (0, 0x13) => Some(Key::Save),
            (0, 0x11) => Some(Key::Quit),
            (0, 0x20..=0x7e) => Some(Key::Char(byte)),
            _ => None,
        };
        self.escape = 0;
        let Some(key) = key else { return Action::None; };
        match self.editor.key(key) {
            Outcome::Idle => Action::None,
            Outcome::Quit => Action::Close,
            Outcome::Save => {
                let creds = users::shell_credentials();
                let new_file = &mut self.new_file;
                self.editor.save_with(|bytes| {
                    let result = if *new_file { vfs::create_file_as(&self.path, bytes, creds) }
                        else { vfs::write_file_as(&self.path, bytes, creds) };
                    result.map(|_| { *new_file = false; }).map_err(|error| error.message)
                });
                let (ready, _, error) = store::file_status();
                if ready && error != "ok" {
                    self.editor.set_message("saved in RAM; disk write failed");
                }
                Action::None
            }
        }
    }
}
