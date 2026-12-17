//! Trusted, compiled-in pages. No URL dispatch to a transport or the VFS.
use super::address::looks_like_host;
use alloc::{vec, vec::Vec};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Start,
    Reader,
    Article,
    History,
    Bookmarks,
    Downloads,
    Menu,
    SearchDenied,
    WebDenied,
    Missing,
}

impl Page {
    pub fn resolve(input: &str) -> Self {
        match input.trim() {
            "" | "about:start" => Self::Start,
            "about:article" => Self::Article,
            "about:reader" => Self::Reader,
            "about:history" => Self::History,
            "about:bookmarks" => Self::Bookmarks,
            "about:downloads" => Self::Downloads,
            s if s.starts_with("about:") => Self::Missing,
            s if !s.contains(':') && !looks_like_host(s) => Self::SearchDenied,
            _ => Self::WebDenied,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Start => "New tab",
            Self::Article => "Local article",
            Self::Reader => "AngelOS! Reader",
            Self::History => "History",
            Self::Bookmarks => "Bookmarks",
            Self::Downloads => "Downloads",
            Self::Menu => "Menu",
            Self::SearchDenied => "HTTPS search unavailable",
            Self::WebDenied => "Public web unavailable",
            Self::Missing => "Local page unavailable",
        }
    }
    pub fn url(self) -> &'static str {
        match self {
            Self::Start => "about:start",
            Self::Article => "about:article",
            Self::Reader => "about:reader",
            Self::History => "about:history",
            Self::Bookmarks => "about:bookmarks",
            Self::Downloads => "about:downloads",
            Self::Menu => "about:menu",
            Self::SearchDenied => "https://html.duckduckgo.com",
            Self::WebDenied => "about:blocked",
            Self::Missing => "about:missing",
        }
    }
    pub fn error(self) -> bool {
        matches!(self, Self::SearchDenied | Self::WebDenied | Self::Missing)
    }
}

pub const ARTICLE: &[&str] = &[
    "AngelOS! Reader",
    "",
    "This local page is part of AngelOS!",
    "It opens without a network connection.",
    "Open about:article for a local HTML page.",
    "",
    "Use Ctrl+F to find text on this page.",
    "Enter goes to the next match.",
    "",
    "Ctrl+L selects the address.",
    "Type about:start to return home.",
    "Ctrl+T opens a new tab.",
    "Ctrl+W closes the current tab.",
    "Ctrl+D bookmarks a local page.",
    "Ctrl+H opens the visit history.",
];
pub const MENU: &[Page] = &[
    Page::Start,
    Page::Reader,
    Page::Article,
    Page::History,
    Page::Bookmarks,
    Page::Downloads,
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Page,
    Address,
    Search,
    Find,
    Confirm,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Render {
    Pending,
    Loading,
    Ready,
    Failed,
    Cancelled,
}
static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
fn generation() -> u64 {
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}
pub fn valid_output(bytes: &[u8]) -> bool {
    (1..=1024).contains(&bytes.len())
        && bytes.iter().all(|b| matches!(b, b'\n' | 32..=126))
        && bytes.split(|b| *b == b'\n').all(|line| line.len() <= 72)
}
pub struct Tab {
    pub generation: u64,
    pub output: [u8; 1024],
    pub render: Render,
    pub private: bool,
    history: Vec<Page>,
    position: usize,
    pub focus: Focus,
    pub edit: Vec<u8>,
    pub selected: bool,
    pub row: usize,
    pub scroll: usize,
}
impl Tab {
    fn new(private: bool) -> Self {
        Self {
            generation: generation(),
            output: [0; 1024],
            render: Render::Pending,
            private,
            history: vec![Page::Start],
            position: 0,
            focus: Focus::Search,
            edit: Vec::new(),
            selected: false,
            row: 0,
            scroll: 0,
        }
    }
    pub fn page(&self) -> Page {
        self.history[self.position]
    }
    pub fn input(&self) -> &str {
        core::str::from_utf8(&self.edit).unwrap_or("")
    }
    pub(super) fn erase(&mut self) {
        for b in &mut self.edit {
            // Keep private input out of recycled allocator blocks.
            unsafe {
                core::ptr::write_volatile(b, 0);
            }
        }
        self.edit.clear();
        self.selected = false;
    }
    fn reset(&mut self) {
        self.generation = generation();
        self.output.fill(0);
        self.render = Render::Pending;
        self.erase();
        self.focus = if self.page() == Page::Start {
            Focus::Search
        } else {
            Focus::Page
        };
        self.row = 0;
        self.scroll = 0;
    }
    pub fn back(&mut self) {
        if !self.can_back() {
            return;
        }
        self.position -= 1;
        self.reset();
    }
    pub fn forward(&mut self) {
        if !self.can_forward() {
            return;
        }
        self.position += 1;
        self.reset();
    }
    pub fn can_back(&self) -> bool {
        self.position > 0
    }
    pub fn can_forward(&self) -> bool {
        self.position + 1 < self.history.len()
    }
    pub fn matches(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let query = self.edit.as_slice();
        ARTICLE.iter().enumerate().flat_map(move |(i, line)| {
            line.as_bytes()
                .windows(query.len().max(1))
                .enumerate()
                .filter(move |(_, part)| part.eq_ignore_ascii_case(query))
                .map(move |(x, _)| (i, x))
        })
    }
}
impl Drop for Tab {
    fn drop(&mut self) {
        self.erase();
    }
}

pub struct Browser {
    pub tabs: Vec<Tab>,
    pub active: usize,
    closed: Vec<Tab>,
    visits: Vec<Page>,
    marks: Vec<Page>,
    pub status: &'static str,
    pub light: bool,
}
impl Browser {
    pub fn new() -> Self {
        Self {
            tabs: vec![Tab::new(false)],
            active: 0,
            closed: Vec::new(),
            visits: Vec::new(),
            marks: Vec::new(),
            status: "",
            light: false,
        }
    }
    pub fn current(&self) -> &Tab {
        &self.tabs[self.active]
    }
    pub fn tab(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }
    fn room(&self, private: bool) -> bool {
        self.tabs.iter().filter(|t| t.private == private).count() < if private { 8 } else { 16 }
    }
    fn open(&mut self, private: bool, reopen: bool) {
        if !self.room(private) {
            self.status = "Tab limit reached";
            return;
        }
        let tab = if reopen {
            let Some(tab) = self.closed.pop() else { return };
            tab
        } else {
            Tab::new(private)
        };
        self.active = self.tabs.len();
        self.tabs.push(tab);
    }
    pub fn close(&mut self, index: usize) -> bool {
        let mut tab = self.tabs.remove(index);
        if !tab.private {
            tab.reset();
            if self.closed.len() == 16 {
                self.closed.remove(0);
            }
            self.closed.push(tab);
        }
        if self.tabs.is_empty() {
            return false;
        }
        if index < self.active || self.active == self.tabs.len() {
            self.active -= 1;
        }
        true
    }
    pub fn navigate(&mut self, page: Page) {
        let tab = self.tab();
        if tab.page() != page {
            tab.history.truncate(tab.position + 1);
            if tab.history.len() == 64 {
                tab.history.remove(0);
            }
            tab.history.push(page);
            tab.position = tab.history.len() - 1;
        }
        tab.reset();
        if !tab.private && matches!(page, Page::Reader | Page::Article | Page::Start) {
            if self.visits.len() == 1000 {
                self.visits.remove(0);
            }
            self.visits.push(page);
        }
    }
    pub fn items(&self) -> &[Page] {
        match self.current().page() {
            Page::History if !self.current().private => &self.visits,
            Page::Bookmarks if !self.current().private => &self.marks,
            Page::Menu => MENU,
            _ => &[],
        }
    }
    pub fn select(&mut self, n: usize) {
        if let Some(page) = self.items().get(n).copied() {
            self.navigate(page);
        }
    }
    pub fn reload_or_stop(&mut self) {
        if self.current().render == Render::Loading {
            self.tab().render = Render::Cancelled;
        } else {
            self.key(18, false);
        }
    }
    pub fn key(&mut self, key: u8, shift: bool) -> bool {
        self.status = "";
        let page = self.current().page();
        let private = self.current().private;
        let focus = self.current().focus;
        if focus == Focus::Confirm {
            if key == 13 {
                self.visits.clear();
                self.tab().reset();
            }
            if key == 27 {
                self.tab().focus = Focus::Page;
            }
            return true;
        }
        match key {
            23 => return self.close(self.active),
            20 => self.open(if shift { false } else { private }, shift),
            14 | 16 => self.open(shift || key == 16, false),
            9 => {
                let n = self.tabs.len();
                self.active = (self.active + if shift { n - 1 } else { 1 }) % n;
            }
            12 => {
                let t = self.tab();
                t.erase();
                t.focus = Focus::Address;
                if t.edit.try_reserve_exact(512).is_ok() {
                    t.edit.extend_from_slice(page.url().as_bytes());
                    t.selected = true;
                }
            }
            18 => {
                self.tab().reset();
                if page.error() {
                    self.status = page.title();
                }
            }
            4 if private => self.status = "Private tab: no saved bookmarks",
            4 => {
                if let Some(i) = self.marks.iter().position(|p| *p == page) {
                    self.marks.remove(i);
                    self.status = "Bookmark removed";
                } else if self.marks.len() >= 256 {
                    self.status = "Bookmark limit reached";
                } else if matches!(page, Page::Reader | Page::Article | Page::Start) {
                    self.marks.push(page);
                    self.status = "Bookmarked for this session";
                }
            }
            8 if focus == Focus::Page => self.navigate(Page::History),
            10 => self.navigate(Page::Downloads),
            6 if page == Page::Reader => {
                let t = self.tab();
                t.erase();
                t.focus = Focus::Find;
                t.row = 0;
            }
            27 => {
                let t = self.tab();
                if matches!(t.render, Render::Loading | Render::Pending) {
                    t.render = Render::Cancelled;
                }
                t.erase();
                t.focus = Focus::Page;
            }
            13 if focus == Focus::Find => {
                let n = self.current().matches().count();
                if n > 0 {
                    self.tab().row = (self.current().row + if shift { n - 1 } else { 1 }) % n;
                }
            }
            13 if matches!(focus, Focus::Search | Focus::Address) => {
                let target = Page::resolve(self.current().input());
                self.navigate(target);
            }
            13 if page.error() => self.status = page.title(),
            b'l' if page == Page::Menu && focus == Focus::Page => self.light = !self.light,
            13 => self.select(self.current().row),
            b'c' if page == Page::History && focus == Focus::Page && !private => {
                self.tab().focus = Focus::Confirm
            }
            b'b' if focus == Focus::Page => self.tab().back(),
            b'f' if focus == Focus::Page => self.tab().forward(),
            b'j' | b'k' if focus == Focus::Page => {
                let limit = self.items().len().saturating_sub(1);
                let t = self.tab();
                if matches!(page, Page::Reader | Page::Article) {
                    t.scroll = if key == b'j' {
                        (t.scroll + 1).min(ARTICLE.len() - 1)
                    } else {
                        t.scroll.saturating_sub(1)
                    };
                } else {
                    t.row = if key == b'j' {
                        (t.row + 1).min(limit)
                    } else {
                        t.row.saturating_sub(1)
                    };
                }
            }
            8 | 127 | 32..=126 if focus != Focus::Page => {
                let t = self.tab();
                if t.selected {
                    t.erase();
                } else if key == 8 || key == 127 {
                    if let Some(b) = t.edit.last_mut() {
                        unsafe { core::ptr::write_volatile(b, 0) }
                        t.edit.pop();
                    }
                }
                if key >= 32
                    && key < 127
                    && t.edit.len() < 512
                    && t.edit.try_reserve_exact(512 - t.edit.len()).is_ok()
                {
                    t.edit.push(key);
                }
                t.row = 0;
            }
            _ => {}
        }
        true
    }
}
