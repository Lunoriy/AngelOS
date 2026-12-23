//! The browser window: tabs, address bar, find bar and the page picture.
//!
//! Pages live in [`crate::browser::service`]; this window only sends orders and
//! shows the newest picture, so it stays quick while a page loads.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{volume, Key, Reply, WindowApp};
use crate::browser::page::Key as PageKey;
use crate::browser::service::{self, Frame, Order, State};
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets;
use crate::gfx::{font, tokens, Rect, Surface};

const TABS: i32 = 44;
const TOOLBAR: i32 = 48;
const TOP: i32 = TABS + TOOLBAR;
/// Pixels one wheel notch moves a page.
const NOTCH: i32 = 96;
const SAVE_EVERY_MS: u64 = 5_000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Focus { Page, Address, Find }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Part {
    Tab(usize), CloseTab(usize), NewTab, Back, Forward, Reload, Address, Star, Bookmarks, History, Dark,
    FindBack, FindNext, FindClose, Page,
}

/// A line of text with a caret. `all` marks everything as selected.
#[derive(Default)]
struct Line { text: Vec<u8>, caret: usize, all: bool }

impl Line {
    fn set(&mut self, text: &str) {
        self.text = text.bytes().filter(|byte| (0x20..0x7F).contains(byte)).collect();
        self.caret = self.text.len();
        self.all = !self.text.is_empty();
    }

    fn as_str(&self) -> &str { core::str::from_utf8(&self.text).unwrap_or("") }

    /// False when the key means nothing to a line.
    fn key(&mut self, key: Key) -> bool {
        let all = core::mem::take(&mut self.all);
        match key {
            Key::Char(byte) => {
                if all { self.text.clear(); self.caret = 0; }
                if self.text.len() < 2048 { self.text.insert(self.caret, byte); self.caret += 1; }
            }
            Key::Backspace if all => { self.text.clear(); self.caret = 0; }
            Key::Delete if all => { self.text.clear(); self.caret = 0; }
            Key::Backspace => if self.caret > 0 { self.caret -= 1; self.text.remove(self.caret); },
            Key::Delete => if self.caret < self.text.len() { self.text.remove(self.caret); },
            Key::Left => self.caret = if all { 0 } else { self.caret.saturating_sub(1) },
            Key::Right => self.caret = if all { self.text.len() } else { (self.caret + 1).min(self.text.len()) },
            Key::Home => self.caret = 0,
            Key::End => self.caret = self.text.len(),
            Key::Ctrl(b'a') => self.all = !self.text.is_empty(),
            Key::Ctrl(b'u') => { self.text.clear(); self.caret = 0; }
            _ => { self.all = all; return false; }
        }
        true
    }

    fn paint(&self, surface: &mut Surface, area: Rect, hint: &str, focused: bool) {
        let face = font::ui();
        let y = area.y + (area.height - face.height) / 2;
        if self.text.is_empty() { font::draw_clipped(surface, face, area.x + 2, y, hint, tokens::DISABLED, area); }
        let text = self.as_str();
        let before = face.text_width(&text[..self.caret]);
        let shift = (before + 3 - area.width).max(0);
        if self.all && focused {
            let width = (face.text_width(text) - shift).min(area.width);
            surface.fill_round_rect(Rect::new(area.x - 2, area.y + 6, width + 4, area.height - 12), 4, tokens::SELECTION);
        }
        font::draw_clipped(surface, face, area.x - shift, y, text, tokens::PRIMARY, area);
        if focused && !self.all { surface.fill_rect(Rect::new(area.x - shift + before, area.y + 8, 2, area.height - 16), tokens::FOCUS); }
    }
}

pub struct Browser {
    state: State,
    frame: Option<Frame>,
    focus: Focus,
    address: Line,
    find: Line,
    finding: bool,
    over: Option<Part>,
    pressed: bool,
    size: (i32, i32),
    asked: (i32, i32),
    home: String,
    saved_at: u64,
    failed: bool,
}

/// Interface fonts hold ASCII only, so names lose their accents.
fn plain(text: &str) -> String {
    let mut out = String::new();
    for ch in text.chars() {
        match ch {
            ' '..='~' => out.push(ch),
            '\u{e4}' => out.push_str("ae"), '\u{f6}' => out.push_str("oe"), '\u{fc}' => out.push_str("ue"), '\u{df}' => out.push_str("ss"),
            '\u{c4}' => out.push_str("Ae"), '\u{d6}' => out.push_str("Oe"), '\u{dc}' => out.push_str("Ue"),
            '\u{e0}'..='\u{e5}' => out.push('a'), '\u{e8}'..='\u{eb}' => out.push('e'), '\u{ec}'..='\u{ef}' => out.push('i'),
            '\u{f2}'..='\u{f5}' => out.push('o'), '\u{f9}'..='\u{fb}' => out.push('u'), '\u{e7}' => out.push('c'), '\u{f1}' => out.push('n'),
            '\u{c0}'..='\u{c5}' => out.push('A'), '\u{c8}'..='\u{cb}' => out.push('E'),
            '\u{2018}' | '\u{2019}' => out.push('\''), '\u{201c}'..='\u{201e}' => out.push('"'),
            '\u{2010}'..='\u{2015}' | '\u{b7}' | '\u{2022}' => out.push('-'), '\u{2026}' => out.push_str("..."),
            '\u{a0}' | '\n' | '\t' => out.push(' '),
            _ => {}
        }
    }
    out
}

fn read_list(path: &str) -> Vec<(String, String)> {
    let Ok(bytes) = volume::load(path) else { return Vec::new(); };
    String::from_utf8_lossy(&bytes).lines().filter_map(|line| {
        let (url, title) = line.split_once('\t').unwrap_or((line, ""));
        (!url.is_empty()).then(|| (url.to_string(), title.to_string()))
    }).take(1000).collect()
}

fn write_list(path: &str, entries: &[(String, String)]) {
    let mut out = String::new();
    for (url, title) in entries { out.push_str(&format!("{}\t{}\n", url.replace(['\t', '\n'], ""), title.replace(['\t', '\n'], " "))); }
    if let Err(error) = volume::save(path, out.as_bytes()) { crate::kprintln!("[web ] {} was not saved: {}", path, error); }
}

impl Browser {
    pub fn new(address: Option<String>) -> Self {
        let failed = !service::start();
        let home = volume::home();
        let bookmarks = read_list(&format!("{}/.browser/bookmarks", home));
        let history = read_list(&format!("{}/.browser/history", home));
        {
            let mut library = service::LIBRARY.lock();
            library.bookmarks = bookmarks;
            library.history = history;
            library.changed = false;
        }
        service::send(Order::NewTab { private: false, address });
        Self { state: State::default(), frame: None, focus: Focus::Page, address: Line::default(), find: Line::default(), finding: false,
            over: None, pressed: false, size: (0, 0), asked: (0, 0), home, saved_at: 0, failed }
    }

    fn save(&mut self) {
        // Another user may be signed in by now.
        if volume::home() != self.home { return; }
        let (bookmarks, history) = {
            let mut library = service::LIBRARY.lock();
            if !library.changed { return; }
            library.changed = false;
            (library.bookmarks.clone(), library.history.clone())
        };
        let folder = format!("{}/.browser", self.home);
        if volume::list(&folder).is_err() { let _ = volume::make_directory(&folder); }
        write_list(&format!("{}/bookmarks", folder), &bookmarks);
        write_list(&format!("{}/history", folder), &history);
    }

    fn url(&self) -> &str { self.state.tabs.get(self.state.active).map_or("", |tab| tab.url.as_str()) }

    fn starred(&self) -> bool {
        let url = self.url();
        !url.is_empty() && service::LIBRARY.lock().bookmarks.iter().any(|(other, _)| other == url)
    }

    fn star(&mut self) -> Reply {
        let Some(tab) = self.state.tabs.get(self.state.active) else { return Reply::Idle; };
        if tab.url.starts_with("about:") || tab.url.is_empty() { return Reply::Idle; }
        let mut library = service::LIBRARY.lock();
        let before = library.bookmarks.len();
        library.bookmarks.retain(|(url, _)| *url != tab.url);
        if library.bookmarks.len() == before { library.bookmarks.push((tab.url.clone(), tab.title.clone())); }
        library.changed = true;
        Reply::Redraw
    }

    fn edit_address(&mut self) -> Reply {
        let url = self.url().to_string();
        self.address.set(if url == "about:start" { "" } else { &url });
        self.focus = Focus::Address;
        Reply::Redraw
    }

    fn page_area(&self) -> Rect { Rect::new(0, TOP, self.size.0, (self.size.1 - TOP).max(1)) }

    fn tab_rect(&self, index: usize) -> Rect {
        let count = self.state.tabs.len().max(1) as i32;
        let width = ((self.size.0 - 56) / count).clamp(44, 230);
        Rect::new(8 + index as i32 * width, 6, width - 4, TABS - 10)
    }

    fn buttons(&self) -> [(Part, Rect); 8] {
        let y = TABS + 8;
        let right = self.size.0 - 8;
        let button = |x| Rect::new(x, y, 32, 32);
        let small = self.size.0 < 620;
        let last = if small { right } else { right - 108 };
        let hide = |x| if small { Rect::new(0, 0, 0, 0) } else { button(x) };
        [(Part::Back, button(8)), (Part::Forward, button(44)), (Part::Reload, button(80)),
            (Part::Bookmarks, hide(right - 104)), (Part::History, hide(right - 68)), (Part::Dark, hide(right - 32)),
            (Part::Star, Rect::new(last - 32, y, 28, 32)), (Part::Address, Rect::new(120, y, last - 120, 32))]
    }

    fn find_area(&self) -> Rect { Rect::new((self.size.0 - 396).max(8), TOP + 10, 380.min(self.size.0 - 16), 44) }

    fn find_buttons(&self) -> [(Part, Rect); 3] {
        let area = self.find_area();
        let button = |from: i32| Rect::new(area.right() - from, area.y + 7, 30, 30);
        [(Part::FindBack, button(104)), (Part::FindNext, button(72)), (Part::FindClose, button(38))]
    }

    fn part(&self, x: i32, y: i32) -> Option<Part> {
        if self.finding {
            if let Some((part, _)) = self.find_buttons().into_iter().find(|(_, rect)| rect.contains(x, y)) { return Some(part); }
            if self.find_area().contains(x, y) { return None; }
        }
        if y >= TOP { return Some(Part::Page); }
        if y < TABS {
            for index in 0..self.state.tabs.len() {
                let rect = self.tab_rect(index);
                if !rect.contains(x, y) { continue; }
                let close = rect.width >= 90 || index == self.state.active;
                return Some(if close && x >= rect.right() - 28 { Part::CloseTab(index) } else { Part::Tab(index) });
            }
            return self.new_tab_rect().contains(x, y).then_some(Part::NewTab);
        }
        self.buttons().into_iter().find(|(_, rect)| rect.contains(x, y)).map(|(part, _)| part)
    }

    fn new_tab_rect(&self) -> Rect {
        let last = self.tab_rect(self.state.tabs.len());
        Rect::new(last.x.min(self.size.0 - 40), 8, 30, 30)
    }

    fn loading(&self) -> bool { self.state.tabs.get(self.state.active).is_some_and(|tab| tab.loading) }

    fn close_tab(&mut self, index: usize) -> Reply {
        if self.state.tabs.len() <= 1 { return Reply::Close; }
        let Some(tab) = self.state.tabs.get(index) else { return Reply::Idle; };
        service::send(Order::CloseTab(tab.id));
        Reply::Idle
    }

    fn show_tab(&mut self, index: usize) -> Reply {
        if let Some(tab) = self.state.tabs.get(index) { service::send(Order::ShowTab(tab.id)); }
        self.focus = Focus::Page;
        self.finding = false;
        Reply::Redraw
    }

    fn act(&mut self, part: Part) -> Reply {
        match part {
            Part::Tab(index) => return self.show_tab(index),
            Part::CloseTab(index) => return self.close_tab(index),
            Part::NewTab => service::send(Order::NewTab { private: false, address: None }),
            Part::Back => service::send(Order::Back),
            Part::Forward => service::send(Order::Forward),
            Part::Reload => service::send(if self.loading() { Order::Stop } else { Order::Reload }),
            Part::Address => return if self.focus == Focus::Address { self.address.all = false; Reply::Redraw } else { self.edit_address() },
            Part::Star => return self.star(),
            Part::Bookmarks => service::send(Order::Go(String::from("about:bookmarks"))),
            Part::History => service::send(Order::Go(String::from("about:history"))),
            Part::Dark => { self.state.dark = !self.state.dark; service::send(Order::Dark(self.state.dark)); }
            Part::FindBack => service::send(Order::FindNext(true)),
            Part::FindNext => service::send(Order::FindNext(false)),
            Part::FindClose => return self.end_find(),
            Part::Page => {}
        }
        Reply::Redraw
    }

    fn end_find(&mut self) -> Reply {
        self.finding = false;
        self.focus = Focus::Page;
        service::send(Order::Find(String::new()));
        Reply::Redraw
    }

    fn start_find(&mut self) -> Reply {
        self.finding = true;
        self.focus = Focus::Find;
        self.find.all = !self.find.text.is_empty();
        if self.find.all { service::send(Order::Find(self.find.as_str().to_string())); }
        Reply::Redraw
    }

    fn paint_tabs(&self, surface: &mut Surface) {
        let ui = font::ui();
        for (index, tab) in self.state.tabs.iter().enumerate() {
            let rect = self.tab_rect(index);
            let active = index == self.state.active;
            let over = matches!(self.over, Some(Part::Tab(other) | Part::CloseTab(other)) if other == index);
            if active { surface.fill_round_rect(rect, 8, tokens::CARD_HIGH); } else if over { surface.fill_round_rect(rect, 8, tokens::CARD); }
            let ink = if active { tokens::PRIMARY } else { tokens::SECONDARY };
            let icon = if tab.loading { Icon::Clock } else if tab.private { Icon::User } else if tab.url.starts_with("about:") { Icon::Angel }
                else if tab.url.starts_with("file:") { Icon::File } else { Icon::Network };
            icons::draw(surface, icon, rect.x + 10, rect.y + (rect.height - 16) / 2, 16, ink);
            let closable = rect.width >= 90 || active;
            let title = plain(if tab.title.is_empty() { if tab.loading { "Loading" } else { &tab.url } } else { &tab.title });
            let room = rect.width - 36 - if closable { 28 } else { 6 };
            if room > 12 { widgets::line(surface, ui, Rect::new(rect.x + 34, rect.y, room, rect.height), &title, ink); }
            if closable && (rect.width >= 60 || over) {
                let close = Rect::new(rect.right() - 28, rect.y + (rect.height - 22) / 2, 22, 22);
                if self.over == Some(Part::CloseTab(index)) { surface.fill_round_rect(close, 6, tokens::HIGHLIGHT); }
                icons::centred(surface, Icon::Close, close, 14, ink);
            }
        }
        let new = self.new_tab_rect();
        if self.over == Some(Part::NewTab) { surface.fill_round_rect(new, 8, tokens::CARD); }
        icons::centred(surface, Icon::Plus, new, 16, tokens::SECONDARY);
    }

    fn paint_toolbar(&self, surface: &mut Surface) {
        for (part, rect) in self.buttons() {
            if rect.width == 0 || matches!(part, Part::Address | Part::Star) { continue; }
            let (icon, usable) = match part {
                Part::Back => (Icon::ChevronLeft, self.state.back),
                Part::Forward => (Icon::ChevronRight, self.state.forward),
                Part::Reload => (if self.loading() { Icon::Close } else { Icon::Refresh }, true),
                Part::Bookmarks => (Icon::Bookmark, true),
                Part::History => (Icon::Clock, true),
                _ => (if self.state.dark { Icon::Moon } else { Icon::Sun }, true),
            };
            surface.fill_round_rect(rect, 8, if usable && self.over == Some(part) { tokens::CARD_HIGH } else { tokens::CARD });
            icons::centred(surface, icon, rect, 16, if usable { tokens::PRIMARY } else { tokens::DISABLED });
        }
        let field = self.buttons()[7].1;
        let editing = self.focus == Focus::Address;
        surface.fill_round_rect(field, 8, tokens::FIELD);
        if editing { widgets::outline(surface, field, 8, tokens::SECONDARY); }
        let url = self.url();
        let secure = url.starts_with("https://");
        let icon = if editing { Icon::Search } else if secure { Icon::Lock } else if url.starts_with("file:") { Icon::File } else { Icon::Search };
        icons::draw(surface, icon, field.x + 10, field.y + 8, 16, tokens::SECONDARY);
        let text = Rect::new(field.x + 36, field.y, field.width - 72, field.height);
        if editing { self.address.paint(surface, text, "Search or type an address", true); }
        else if url.is_empty() || url == "about:start" { self.empty_address(surface, text); }
        else {
            // The host stands out, because it says who the page is from.
            let shown = url.strip_prefix("https://").unwrap_or(url);
            let split = if secure { shown.find('/').unwrap_or(shown.len()) } else { shown.len() };
            let face = font::ui();
            let y = text.y + (text.height - face.height) / 2;
            let (host, rest) = (plain(&shown[..split]), plain(&shown[split..]));
            font::draw_clipped(surface, face, text.x, y, &host, tokens::PRIMARY, text);
            let room = text.width - face.text_width(&host);
            if room > 20 && rest != "/" { font::draw_clipped(surface, face, text.x + face.text_width(&host), y, &font::fit(face, &rest, room), tokens::DISABLED, text); }
        }
        let star = self.buttons()[6].1;
        if !url.starts_with("about:") && !url.is_empty() {
            let on = self.starred();
            icons::centred(surface, if on { Icon::StarFull } else { Icon::Star }, star, 17, if on { tokens::PRIMARY } else { tokens::SECONDARY });
        }
        let (done, total) = self.state.progress;
        surface.fill_rect(Rect::new(0, TOP - 1, self.size.0, 1), tokens::HAIRLINE);
        if total > 0 { surface.fill_rect(Rect::new(0, TOP - 2, (self.size.0 as i64 * done as i64 / total as i64) as i32, 2), tokens::PRIMARY); }
    }

    fn empty_address(&self, surface: &mut Surface, area: Rect) {
        widgets::line(surface, font::ui(), area, "Search or type an address", tokens::DISABLED);
    }

    /// Copy the page picture into the window, inside its rounded lower corners.
    fn paint_page(&self, surface: &mut Surface) {
        let area = self.page_area();
        let Some(frame) = &self.frame else {
            if self.failed { widgets::label(surface, font::ui(), area, "There is not enough memory for the browser", tokens::SECONDARY); }
            return;
        };
        let (width, height) = (frame.width.min(area.width).max(0) as usize, frame.height.min(area.height).max(0));
        for y in 0..height {
            let to = ((area.y + y) * surface.width) as usize;
            let from = (y * frame.width) as usize;
            let row = &frame.pixels[from..from + width];
            if surface.height - area.y - y > 24 { surface.pixels[to..to + width].copy_from_slice(row); continue; }
            for (x, pixel) in row.iter().enumerate() {
                let edge = x < 24 || x + 24 >= surface.width as usize;
                let cover = if edge { ((surface.pixels[to + x] >> 24) * 255 / 0xE0).min(255) } else { 255 };
                surface.pixels[to + x] = (pixel & 0xFF_FFFF) | cover << 24;
            }
        }
    }

    fn paint_find(&self, surface: &mut Surface) {
        let area = self.find_area();
        surface.fill_round_rect(area, 10, 0xFF1C_1C1C);
        widgets::outline(surface, area, 10, tokens::HAIRLINE);
        let (at, count) = self.state.found;
        let note = if self.find.text.is_empty() { String::new() } else if count == 0 { String::from("none") } else { format!("{}/{}", at, count) };
        let small = font::small();
        font::draw_right(surface, small, area.right() - 112, area.y + (area.height - small.height) / 2, &note, tokens::SECONDARY);
        self.find.paint(surface, Rect::new(area.x + 14, area.y + 6, area.width - 190, 32), "Find on this page", self.focus == Focus::Find);
        for (part, rect) in self.find_buttons() {
            if self.over == Some(part) { surface.fill_round_rect(rect, 6, tokens::CARD_HIGH); }
            icons::centred(surface, match part { Part::FindBack => Icon::ChevronUp, Part::FindNext => Icon::ChevronDown, _ => Icon::Close }, rect, 14, tokens::PRIMARY);
        }
    }
}

impl WindowApp for Browser {
    fn title(&self) -> String {
        match self.state.tabs.get(self.state.active).map(|tab| plain(&tab.title)) {
            Some(title) if !title.is_empty() => format!("{} - Browser", title),
            _ => String::from("Browser"),
        }
    }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let area = self.page_area();
        if self.asked != (area.width, area.height) {
            self.asked = (area.width, area.height);
            service::send(Order::Size(area.width, area.height));
        }
        self.paint_tabs(surface);
        self.paint_toolbar(surface);
        self.paint_page(surface);
        if self.finding { self.paint_find(surface); }
        if let Some(link) = &self.state.hover {
            let small = font::small();
            let text = plain(link);
            let text = font::fit(small, &text, self.size.0 / 2);
            let width = small.text_width(&text) + 20;
            let plate = Rect::new(10, self.size.1 - 36, width, 26);
            surface.fill_round_rect(plate, 7, 0xFF1C_1C1C);
            widgets::outline(surface, plate, 7, tokens::HAIRLINE);
            widgets::line(surface, small, Rect::new(plate.x + 10, plate.y, width - 10, 26), &text, tokens::SECONDARY);
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Ctrl(b't') => return self.act(Part::NewTab),
            Key::Ctrl(b'n') => { service::send(Order::NewTab { private: true, address: None }); return Reply::Idle; }
            Key::Ctrl(b'w') => return self.close_tab(self.state.active),
            Key::Ctrl(b'l') | Key::Function(6) => return self.edit_address(),
            Key::Ctrl(b'r') | Key::Function(5) => { service::send(Order::Reload); return Reply::Idle; }
            Key::Ctrl(b'f') => return self.start_find(),
            Key::Ctrl(b'd') => return self.star(),
            Key::Ctrl(b'b') => return self.act(Part::Bookmarks),
            Key::Ctrl(b'y') => return self.act(Part::History),
            Key::Function(3) if self.finding => return self.act(Part::FindNext),
            Key::Function(7) => return self.show_tab((self.state.active + self.state.tabs.len().max(1) - 1) % self.state.tabs.len().max(1)),
            Key::Function(8) => return self.show_tab((self.state.active + 1) % self.state.tabs.len().max(1)),
            _ => {}
        }
        match self.focus {
            Focus::Address => match key {
                Key::Enter => {
                    let text = self.address.as_str().trim().to_string();
                    self.focus = Focus::Page;
                    if !text.is_empty() { service::send(Order::Go(text)); }
                    Reply::Redraw
                }
                Key::Escape | Key::Tab => { self.focus = Focus::Page; Reply::Redraw }
                key => Reply::redraw(self.address.key(key)),
            },
            Focus::Find => match key {
                Key::Enter | Key::Down => self.act(Part::FindNext),
                Key::Up => self.act(Part::FindBack),
                Key::Escape => self.end_find(),
                key => {
                    let changed = self.find.key(key);
                    if changed { service::send(Order::Find(self.find.as_str().to_string())); }
                    Reply::redraw(changed)
                }
            },
            Focus::Page => {
                if key == Key::Escape {
                    if self.finding { return self.end_find(); }
                    if self.loading() { service::send(Order::Stop); }
                }
                if key == Key::Char(b'/') && !self.state.editing { return self.start_find(); }
                // Backspace goes back, unless someone types in a field.
                if key == Key::Backspace && !self.state.editing { service::send(Order::Back); return Reply::Idle; }
                service::send(Order::Key(match key {
                    Key::Char(byte) => PageKey::Char(byte), Key::Enter => PageKey::Enter, Key::Tab => PageKey::Tab,
                    Key::Backspace => PageKey::Backspace, Key::Delete => PageKey::Delete, Key::Escape => PageKey::Escape,
                    Key::Up => PageKey::Up, Key::Down => PageKey::Down, Key::Left => PageKey::Left, Key::Right => PageKey::Right,
                    Key::Home => PageKey::Home, Key::End => PageKey::End, Key::PageUp => PageKey::PageUp, Key::PageDown => PageKey::PageDown,
                    Key::Ctrl(_) | Key::Function(_) => return Reply::Idle,
                }));
                Reply::Idle
            }
        }
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        let had = self.focus;
        match self.part(x, y) {
            Some(Part::Page) => {
                self.focus = Focus::Page;
                self.pressed = true;
                service::send(Order::Press(x, y - TOP));
                Reply::redraw(had != Focus::Page)
            }
            Some(part) => { if part != Part::Address { self.focus = Focus::Page; } self.act(part) }
            None => { if self.finding && y >= TOP { self.focus = Focus::Find; } Reply::Redraw }
        }
    }

    fn alternate(&mut self, x: i32, y: i32) -> Option<Reply> {
        match self.part(x, y) {
            Some(Part::Page) if self.state.hover.is_some() => { service::send(Order::Alternate(x, y - TOP)); Some(Reply::Idle) }
            Some(Part::Tab(index)) => Some(self.close_tab(index)),
            Some(Part::Page) => Some(Reply::Idle),
            _ => None,
        }
    }

    fn drag(&mut self, x: i32, y: i32) -> Reply {
        if self.pressed { service::send(Order::Drag(x, y - TOP)); }
        Reply::Idle
    }

    fn release(&mut self) -> Reply {
        if core::mem::take(&mut self.pressed) { service::send(Order::Release); }
        Reply::Idle
    }

    fn hover(&mut self, x: i32, y: i32) -> Reply {
        let part = self.part(x, y);
        if part == Some(Part::Page) { service::send(Order::Hover(x, y - TOP)); }
        let changed = part != self.over;
        self.over = part;
        Reply::redraw(changed)
    }

    fn wheel_at(&mut self, x: i32, y: i32, delta: i32) -> Reply {
        if y < TABS && self.state.tabs.len() > 1 {
            let count = self.state.tabs.len();
            return self.show_tab(if delta < 0 { (self.state.active + 1) % count } else { (self.state.active + count - 1) % count });
        }
        service::send(Order::Wheel(x, y - TOP, -delta * NOTCH));
        Reply::Idle
    }

    fn tick(&mut self, now: u64) -> Reply {
        let mut changed = false;
        if let Some(state) = service::take_state() {
            let new = state.tabs.get(state.active).is_some_and(|tab| tab.url == "about:start")
                && state.tabs.get(state.active).map(|tab| tab.id) != self.state.tabs.get(self.state.active).map(|tab| tab.id);
            self.state = state;
            if new { self.edit_address(); }
            changed = true;
        }
        if let Some(frame) = service::take_frame() {
            if let Some(old) = self.frame.replace(frame) { service::give_back(old.pixels); }
            changed = true;
        }
        if now.saturating_sub(self.saved_at) > SAVE_EVERY_MS { self.saved_at = now; self.save(); }
        Reply::redraw(changed)
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        self.save();
        service::send(Order::Quit);
        let mut library = service::LIBRARY.lock();
        *library = service::Library::default();
    }
}
