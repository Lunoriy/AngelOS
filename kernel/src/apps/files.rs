//! File manager on the whole file tree, with the rights of the session user.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::volume::{self, SessionFs};
use super::{fields_at, month_name, size_text, Key, Reply, WindowApp};
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets::{self, Look};
use crate::gfx::wm::AppKind;
use crate::gfx::{font, tokens, Rect, Surface};
use crate::vfs;

const TOOLBAR: i32 = 52;
const HEADER: i32 = 28;
const ROW: i32 = 34;
const FOOTER: i32 = 30;
const SIDEBAR: i32 = 168;
/// Below this width the sidebar makes room for the list.
const SIDEBAR_FROM: i32 = 600;

/// The one-line question over the footer.
enum Ask {
    Rename(String),
    Folder,
    File,
    Delete(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool { Back, Up, Folder, File, Copy, Paste, Rename, Delete }

const TOOLS: [(Tool, Icon); 6] = [(Tool::Folder, Icon::Folder), (Tool::File, Icon::File),
    (Tool::Copy, Icon::Copy), (Tool::Paste, Icon::Save), (Tool::Rename, Icon::Pencil), (Tool::Delete, Icon::Trash)];

pub struct Files {
    path: String,
    entries: Vec<vfs::Entry>,
    selected: usize,
    first: usize,
    history: Vec<String>,
    places: Vec<(&'static str, String, Icon)>,
    ask: Option<(Ask, String)>,
    clipboard: Option<String>,
    status: String,
    size: (i32, i32),
}

/// What opens a file of this name.
pub fn app_for(name: &str) -> AppKind {
    let extension = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    if matches!(extension.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp") { AppKind::Viewer }
    else if matches!(extension.as_str(), "html" | "htm" | "svg" | "mp4" | "m4v") { AppKind::Browser } else { AppKind::Editor }
}

fn icon_for(entry: &vfs::Entry) -> Icon {
    if entry.is_dir { return Icon::Folder; }
    let extension = entry.name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match extension.as_str() {
        "txt" | "md" | "conf" | "log" | "rs" | "c" | "h" | "sh" | "toml" | "json" => Icon::Text,
        "zip" | "tar" | "gz" | "apk" | "xz" => Icon::Archive,
        "mp4" | "m4v" => Icon::Play,
        "html" | "htm" => Icon::Network,
        _ if app_for(&entry.name) == AppKind::Viewer => Icon::Image,
        _ => Icon::File,
    }
}

impl Files {
    pub fn new(path: Option<String>) -> Self {
        let home = volume::home();
        let start = path.filter(|path| volume::list(path).is_ok())
            .or_else(|| volume::list(&home).is_ok().then(|| home.clone()))
            .unwrap_or_else(|| String::from("/"));
        let mut places = Vec::new();
        for (name, path, icon) in [("Home", home, Icon::User), ("System", String::from("/"), Icon::Monitor),
            ("Users", String::from("/home"), Icon::Folder), ("Configuration", String::from("/etc"), Icon::Settings),
            ("Temporary", String::from("/tmp"), Icon::Clock), ("Drives", String::from("/mnt"), Icon::Archive)] {
            if volume::list(&path).is_ok() { places.push((name, path, icon)); }
        }
        let mut files = Self { path: start, entries: Vec::new(), selected: 0, first: 0, history: Vec::new(), places,
            ask: None, clipboard: None, status: String::new(), size: (0, 0) };
        files.reload(None);
        files
    }

    /// Read the folder again and keep `name` selected when it is there.
    fn reload(&mut self, name: Option<&str>) {
        match volume::list(&self.path) {
            Ok(mut entries) => {
                entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir)
                    .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase())));
                self.entries = entries;
            }
            Err(error) => {
                self.entries.clear();
                self.status = error;
            }
        }
        if let Some(index) = name.and_then(|name| self.entries.iter().position(|entry| entry.name == name)) {
            self.selected = index;
        }
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
        self.reveal();
    }

    fn go(&mut self, path: String, remember: bool) {
        if path == self.path { return; }
        // Going up selects the folder we came from.
        let from = path.len() < self.path.len() && files_view::parent(&self.path) == path;
        let name = from.then(|| files_view::leaf(&self.path).to_string());
        if let Err(error) = volume::list(&path) { self.status = error; return; }
        let previous = core::mem::replace(&mut self.path, path);
        if remember {
            self.history.push(previous);
            if self.history.len() > 32 { self.history.remove(0); }
        }
        self.status.clear();
        self.selected = 0;
        self.first = 0;
        self.reload(name.as_deref());
    }

    fn list_rect(&self) -> Rect {
        let left = if self.size.0 >= SIDEBAR_FROM { SIDEBAR } else { 0 };
        Rect::new(left, TOOLBAR + HEADER, self.size.0 - left, self.size.1 - TOOLBAR - HEADER - FOOTER)
    }

    fn visible(&self) -> usize { (self.list_rect().height / ROW).max(1) as usize }

    fn reveal(&mut self) {
        let rows = self.visible();
        if self.selected < self.first { self.first = self.selected; }
        if self.selected >= self.first + rows { self.first = self.selected + 1 - rows; }
        self.first = self.first.min(self.entries.len().saturating_sub(rows));
    }

    fn chosen(&self) -> Option<&vfs::Entry> { self.entries.get(self.selected) }

    fn chosen_path(&self) -> Option<String> { self.chosen().map(|entry| files_view::join(&self.path, &entry.name)) }

    fn open(&mut self) -> Reply {
        let (Some(entry), Some(path)) = (self.chosen(), self.chosen_path()) else { return Reply::Idle; };
        if entry.is_dir { self.go(path, true); return Reply::Redraw; }
        Reply::Open(app_for(&entry.name), Some(path))
    }

    fn tool(&mut self, tool: Tool) -> Reply {
        self.status.clear();
        match tool {
            Tool::Back => match self.history.pop() {
                Some(path) => self.go(path, false),
                None => return Reply::Idle,
            },
            Tool::Up => self.go(files_view::parent(&self.path), true),
            Tool::Folder => self.ask = Some((Ask::Folder, String::new())),
            Tool::File => self.ask = Some((Ask::File, String::new())),
            Tool::Copy => if let Some(path) = self.chosen_path() {
                self.status = format!("{} is ready to paste", files_view::leaf(&path));
                self.clipboard = Some(path);
            },
            Tool::Paste => self.paste(),
            Tool::Rename => if let Some(name) = self.chosen().map(|entry| entry.name.clone()) {
                self.ask = Some((Ask::Rename(name.clone()), name));
            },
            Tool::Delete => if let Some(name) = self.chosen().map(|entry| entry.name.clone()) {
                self.ask = Some((Ask::Delete(name), String::new()));
            },
        }
        Reply::Redraw
    }

    fn paste(&mut self) {
        let Some(from) = self.clipboard.clone() else {
            self.status = String::from("Nothing was copied yet");
            return;
        };
        if self.path == from || self.path.starts_with(&format!("{}/", from)) {
            self.status = String::from("A folder cannot be copied into itself");
            return;
        }
        let leaf = files_view::leaf(&from).to_string();
        let (stem, extension) = match leaf.rfind('.') {
            Some(dot) if dot > 0 => (&leaf[..dot], &leaf[dot..]),
            _ => (leaf.as_str(), ""),
        };
        // `name.txt`, then `name-2.txt`, `name-3.txt`.
        let mut name = leaf.clone();
        let mut number = 2;
        while self.entries.iter().any(|entry| entry.name == name) {
            name = format!("{}-{}{}", stem, number, extension);
            number += 1;
        }
        let result = files_view::copy_tree(&mut SessionFs, &from, &files_view::join(&self.path, &name));
        self.finish(result, &name, "copied");
    }

    fn finish(&mut self, result: Result<(), String>, name: &str, done: &str) {
        self.status = match result {
            Ok(()) => format!("{} {}", name, done),
            Err(error) => error,
        };
        self.reload(Some(name));
    }

    fn answer(&mut self) {
        let Some((ask, text)) = self.ask.take() else { return; };
        let name = String::from(text.trim());
        if let Ask::Delete(name) = ask {
            use files_view::FileSystem;
            let path = files_view::join(&self.path, &name);
            let is_dir = self.entries.iter().any(|entry| entry.name == name && entry.is_dir);
            let result = SessionFs.delete(&path, is_dir);
            return self.finish(result, &name, "deleted");
        }
        if !files_view::valid_name(&name) {
            self.status = String::from("This name is not allowed");
            return;
        }
        if self.entries.iter().any(|entry| entry.name == name) {
            self.status = format!("{} already exists", name);
            return;
        }
        let path = files_view::join(&self.path, &name);
        match ask {
            Ask::Folder => { let result = volume::make_directory(&path); self.finish(result, &name, "created"); }
            Ask::File => { let result = volume::save(&path, b""); self.finish(result, &name, "created"); }
            Ask::Rename(old) => {
                use files_view::FileSystem;
                let result = SessionFs.rename(&files_view::join(&self.path, &old), &path);
                self.finish(result, &name, "renamed");
            }
            Ask::Delete(_) => {}
        }
    }

    fn tool_rects(&self) -> Vec<(Tool, Icon, Rect)> {
        let mut out = Vec::new();
        out.push((Tool::Back, Icon::ChevronLeft, Rect::new(10, 10, 32, 32)));
        out.push((Tool::Up, Icon::Up, Rect::new(46, 10, 32, 32)));
        let left = self.size.0 - 10 - TOOLS.len() as i32 * 36 + 4;
        for (index, (tool, icon)) in TOOLS.into_iter().enumerate() {
            out.push((tool, icon, Rect::new(left + index as i32 * 36, 10, 32, 32)));
        }
        out
    }

    /// Buttons of the open question: confirm, cancel.
    fn ask_rects(&self) -> (Rect, Rect, Rect) {
        let bar = Rect::new(self.list_rect().x + 10, self.size.1 - FOOTER - 60, self.list_rect().width - 20, 56);
        (bar, Rect::new(bar.right() - 184, bar.y + 10, 84, 36), Rect::new(bar.right() - 94, bar.y + 10, 84, 36))
    }

    fn place_rect(index: usize) -> Rect { Rect::new(8, TOOLBAR + 8 + index as i32 * 36, SIDEBAR - 16, 34) }
}

impl WindowApp for Files {
    fn title(&self) -> String { format!("Files - {}", self.path) }

    fn paint(&mut self, surface: &mut Surface, focused: bool) {
        let resized = self.size != (surface.width, surface.height);
        self.size = (surface.width, surface.height);
        if resized { self.reveal(); }
        let (ui, small) = (font::ui(), font::small());
        surface.fill_rect(Rect::new(0, TOOLBAR, surface.width, 1), tokens::HAIRLINE);
        let tools = self.tool_rects();
        for (tool, icon, rect) in &tools {
            let usable = match tool {
                Tool::Back => !self.history.is_empty(),
                Tool::Up => self.path != "/",
                Tool::Paste => self.clipboard.is_some(),
                Tool::Copy | Tool::Rename | Tool::Delete => self.chosen().is_some(),
                _ => true,
            };
            surface.fill_round_rect(*rect, 8, tokens::CARD);
            icons::centred(surface, *icon, *rect, 16, if usable { tokens::PRIMARY } else { tokens::DISABLED });
        }
        let crumb = Rect::new(86, 10, tools[2].2.x - 96, 32);
        surface.fill_round_rect(crumb, 8, tokens::FIELD);
        // A long path keeps its end, because that names the folder.
        let shift = (ui.text_width(&self.path) - crumb.width + 24).max(0);
        font::draw_clipped(surface, ui, crumb.x + 12 - shift, crumb.y + 4, &self.path, tokens::PRIMARY,
            Rect::new(crumb.x + 8, crumb.y, crumb.width - 16, crumb.height));

        let list = self.list_rect();
        if list.x > 0 {
            surface.fill_rect(Rect::new(0, TOOLBAR + 1, SIDEBAR, surface.height - TOOLBAR - 1 - FOOTER), 0x3000_0000);
            surface.fill_rect(Rect::new(SIDEBAR - 1, TOOLBAR, 1, surface.height - TOOLBAR - FOOTER), tokens::HAIRLINE);
            for (index, (name, path, icon)) in self.places.iter().enumerate() {
                let rect = Self::place_rect(index);
                let here = *path == self.path;
                if here { surface.fill_round_rect(rect, 8, tokens::CARD_HIGH); }
                let ink = if here { tokens::PRIMARY } else { tokens::SECONDARY };
                icons::draw(surface, *icon, rect.x + 10, rect.y + 9, 16, ink);
                widgets::line(surface, ui, Rect::new(rect.x + 36, rect.y, rect.width - 40, rect.height), name, ink);
            }
        }
        // Narrow windows drop the date, then the size.
        let dates = list.width >= 520;
        let sizes = list.width >= 320;
        let size_right = list.right() - if dates { 170 } else { 20 };
        let head = TOOLBAR + 6;
        font::draw(surface, small, list.x + 48, head, "Name", tokens::DISABLED);
        if sizes { font::draw_right(surface, small, size_right, head, "Size", tokens::DISABLED); }
        if dates { font::draw_right(surface, small, list.right() - 24, head, "Changed", tokens::DISABLED); }

        let rows = self.visible();
        if self.entries.is_empty() {
            widgets::label(surface, ui, Rect::new(list.x, list.y, list.width, 120), "This folder is empty", tokens::DISABLED);
        }
        for (offset, entry) in self.entries.iter().skip(self.first).take(rows).enumerate() {
            let index = self.first + offset;
            let rect = Rect::new(list.x + 8, list.y + offset as i32 * ROW, list.width - 20, ROW - 2);
            let chosen = index == self.selected;
            let look = if chosen && focused { Look::Active } else { Look::Normal };
            if chosen {
                surface.fill_round_rect(rect, 8, if focused { tokens::PRIMARY } else { tokens::CARD_HIGH });
            }
            let middle = |face: font::Font| rect.y + (rect.height - face.height) / 2;
            icons::draw(surface, icon_for(entry), rect.x + 12, rect.y + 7, 18,
                if chosen || entry.is_dir { look.ink() } else { tokens::SECONDARY });
            let name_right = if sizes { size_right - 84 } else { rect.right() - 8 };
            widgets::line(surface, ui, Rect::new(rect.x + 40, rect.y, name_right - rect.x - 40, rect.height), &entry.name, look.ink());
            if sizes {
                let text = if entry.is_dir { format!("{} items", entry.children) } else { size_text(entry.size as u64) };
                font::draw_right(surface, small, size_right, middle(small), &text, look.quiet_ink());
            }
            if dates && entry.modified > 0 {
                let time = fields_at(entry.modified as i64);
                let text = format!("{} {} {}, {:02}:{:02}", time.day, month_name(time.month), time.year, time.hour, time.minute);
                font::draw_right(surface, small, list.right() - 24, middle(small), &text, look.quiet_ink());
            }
        }
        widgets::scrollbar(surface, list, self.first, rows, self.entries.len());

        let footer = Rect::new(0, surface.height - FOOTER, surface.width, FOOTER);
        surface.fill_rect(Rect::new(0, footer.y, surface.width, 1), tokens::HAIRLINE);
        let folders = self.entries.iter().filter(|entry| entry.is_dir).count();
        let count = format!("{} folders, {} files", folders, self.entries.len() - folders);
        let text = if self.status.is_empty() { &count } else { &self.status };
        widgets::line(surface, small, Rect::new(16, footer.y, footer.width - 140, FOOTER), text, tokens::SECONDARY);
        let total: usize = self.entries.iter().map(|entry| if entry.is_dir { 0 } else { entry.size }).sum();
        font::draw_right(surface, small, footer.right() - 16, footer.y + 6, &size_text(total as u64), tokens::DISABLED);

        if let Some((ask, text)) = &self.ask {
            let (bar, yes, no) = self.ask_rects();
            surface.fill_round_rect(bar, 10, 0xFF1A_1A1A);
            widgets::outline(surface, bar, 10, tokens::SECONDARY);
            let room = Rect::new(bar.x + 12, bar.y + 10, yes.x - bar.x - 24, 36);
            let (confirm, hint) = match ask {
                Ask::Delete(name) => {
                    widgets::line(surface, ui, room, &format!("Delete {}?", name), tokens::PRIMARY);
                    ("Delete", "")
                }
                Ask::Folder => ("Create", "Folder name"),
                Ask::File => ("Create", "File name"),
                Ask::Rename(_) => ("Rename", "New name"),
            };
            if !hint.is_empty() { widgets::field(surface, room, None, text, hint, true); }
            widgets::button(surface, yes, confirm, Look::Active);
            widgets::button(surface, no, "Cancel", Look::Normal);
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        if let Some((ask, text)) = &mut self.ask {
            let typing = !matches!(ask, Ask::Delete(_));
            match key {
                Key::Escape => self.ask = None,
                Key::Enter => self.answer(),
                Key::Backspace => { text.pop(); }
                Key::Char(byte @ b' '..=b'~') if typing && text.len() < files_view::MAX_NAME_BYTES => text.push(byte as char),
                Key::Char(b'y') if !typing => self.answer(),
                Key::Char(b'n') if !typing => self.ask = None,
                _ => return Reply::Idle,
            }
            return Reply::Redraw;
        }
        let last = self.entries.len().saturating_sub(1);
        match key {
            Key::Up => self.selected = self.selected.saturating_sub(1),
            Key::Down => self.selected = (self.selected + 1).min(last),
            Key::PageUp => self.selected = self.selected.saturating_sub(self.visible()),
            Key::PageDown => self.selected = (self.selected + self.visible()).min(last),
            Key::Home => self.selected = 0,
            Key::End => self.selected = last,
            Key::Enter | Key::Right => return self.open(),
            Key::Backspace | Key::Left => return self.tool(Tool::Up),
            Key::Delete => return self.tool(Tool::Delete),
            Key::Function(2) => return self.tool(Tool::Rename),
            Key::Function(5) | Key::Ctrl(b'r') => { self.status.clear(); self.reload(None); }
            Key::Ctrl(b'c') => return self.tool(Tool::Copy),
            Key::Ctrl(b'v') => return self.tool(Tool::Paste),
            Key::Ctrl(b'n') => return self.tool(Tool::Folder),
            // A letter jumps to the next name that starts with it.
            Key::Char(byte) if byte.is_ascii_graphic() => {
                let count = self.entries.len();
                let found = (1..=count).map(|step| (self.selected + step) % count)
                    .find(|index| self.entries[*index].name.as_bytes()[0].eq_ignore_ascii_case(&byte));
                match found { Some(index) => self.selected = index, None => return Reply::Idle }
            }
            _ => return Reply::Idle,
        }
        self.reveal();
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, double: bool) -> Reply {
        if self.ask.is_some() {
            let (bar, yes, no) = self.ask_rects();
            if yes.contains(x, y) { self.answer(); return Reply::Redraw; }
            if no.contains(x, y) || !bar.contains(x, y) { self.ask = None; return Reply::Redraw; }
            return Reply::Idle;
        }
        if let Some((tool, _, _)) = self.tool_rects().into_iter().find(|(_, _, rect)| rect.contains(x, y)) {
            return self.tool(tool);
        }
        let list = self.list_rect();
        if x < list.x {
            let place = (0..self.places.len()).find(|index| Self::place_rect(*index).contains(x, y));
            return match place {
                Some(index) => { self.go(self.places[index].1.clone(), true); Reply::Redraw }
                None => Reply::Idle,
            };
        }
        if !list.contains(x, y) { return Reply::Idle; }
        let index = self.first + ((y - list.y) / ROW) as usize;
        if index >= self.entries.len() { return Reply::Idle; }
        self.selected = index;
        if double { return self.open(); }
        Reply::Redraw
    }

    fn wheel(&mut self, delta: i32) -> Reply {
        let limit = self.entries.len().saturating_sub(self.visible());
        let next = (self.first as i32 - delta * 3).clamp(0, limit as i32) as usize;
        Reply::redraw(core::mem::replace(&mut self.first, next) != next)
    }
}
