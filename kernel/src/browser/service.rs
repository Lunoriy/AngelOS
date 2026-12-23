//! The browser behind the window: one thread that owns every tab and one that
//! talks to the network.
//!
//! The window sends [`Order`]s and shows the newest [`Frame`] and [`State`]. It
//! never waits for a page, and a slow page or server never stops the desktop.
//! All pages live on the page thread; only finished pixels, plain text and
//! downloaded bytes cross a thread border.

use super::cookies::CookieJar;
use super::face::Fonts;
use super::page::{self, Answer, Content, Go, Key, Kind, Page};
use super::paint::{Canvas, Painter};
use super::{address, netwire, pages, web};
use crate::apps::volume;
use crate::sync::SpinLock;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

pub enum Order {
    /// Open an address or a search in the active tab.
    Go(String),
    NewTab { private: bool, address: Option<String> },
    CloseTab(u64),
    ShowTab(u64),
    Size(i32, i32),
    Back, Forward, Reload, Stop,
    Hover(i32, i32), Press(i32, i32), Drag(i32, i32), Release, Wheel(i32, i32, i32),
    /// Right button: open the link in another tab.
    Alternate(i32, i32),
    Key(Key),
    Find(String), FindNext(bool),
    Dark(bool),
    /// Close every tab.
    Quit,
}

pub struct Frame { pub pixels: Vec<u32>, pub width: i32, pub height: i32 }

#[derive(Clone, Default)]
pub struct TabState { pub id: u64, pub title: String, pub url: String, pub loading: bool, pub private: bool }

/// What the window shows around the page.
#[derive(Clone, Default)]
pub struct State {
    pub tabs: Vec<TabState>,
    pub active: usize,
    pub back: bool,
    pub forward: bool,
    pub progress: (u32, u32),
    pub hover: Option<String>,
    pub found: (usize, usize),
    pub editing: bool,
    pub dark: bool,
}

/// Bookmarks and history: address and title, oldest first.
#[derive(Default)]
pub struct Library { pub bookmarks: Vec<pages::Entry>, pub history: Vec<pages::Entry>, pub changed: bool }

struct Request { page: u64, id: u32, kind: Option<Kind>, url: String, method: String, body: Option<String> }

static ORDERS: SpinLock<VecDeque<Order>> = SpinLock::new(VecDeque::new());
static FRAME: SpinLock<Option<Frame>> = SpinLock::new(None);
static SPARE: SpinLock<Option<Vec<u32>>> = SpinLock::new(None);
static STATE: SpinLock<Option<State>> = SpinLock::new(None);
pub static LIBRARY: SpinLock<Library> = SpinLock::new(Library { bookmarks: Vec::new(), history: Vec::new(), changed: false });
static REQUESTS: SpinLock<Vec<Request>> = SpinLock::new(Vec::new());
static ANSWERS: SpinLock<VecDeque<(u64, u32, Answer)>> = SpinLock::new(VecDeque::new());
/// Page the network thread works for.
static BUSY_FOR: AtomicU64 = AtomicU64::new(0);
static FORGET_COOKIES: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);

const PAGE_STACK: usize = 4 * 1024 * 1024 - 8192;
const NET_STACK: usize = 512 * 1024 - 8192;
/// Longest wait for style sheets before a page shows without them.
const STYLE_WAIT_MS: u64 = 6_000;
const MAX_TABS: usize = 24;
const MAX_HISTORY: usize = 500;

/// Start both threads. False when there is no memory for them.
pub fn start() -> bool {
    if RUNNING.swap(true, Ordering::AcqRel) { return true; }
    let up = crate::sched::spawn_large(1, page_thread, "browser", PAGE_STACK).is_some()
        && crate::sched::spawn_large(1, net_thread, "browser-net", NET_STACK).is_some();
    if !up { RUNNING.store(false, Ordering::Release); }
    up
}

pub fn send(order: Order) {
    let mut orders = ORDERS.lock();
    // Only the last pointer position counts.
    if let (Order::Hover(..), Some(Order::Hover(..))) | (Order::Drag(..), Some(Order::Drag(..))) = (&order, orders.back()) { orders.pop_back(); }
    if let (Order::Wheel(x, y, more), Some(Order::Wheel(_, _, distance))) = (&order, orders.back()) {
        let total = distance + more;
        let (x, y) = (*x, *y);
        orders.pop_back();
        orders.push_back(Order::Wheel(x, y, total));
        return;
    }
    orders.push_back(order);
}

pub fn take_frame() -> Option<Frame> { FRAME.lock().take() }
pub fn give_back(pixels: Vec<u32>) { let old = SPARE.lock().replace(pixels); drop(old); }
pub fn take_state() -> Option<State> { STATE.lock().take() }

// -- Network thread --------------------------------------------------------

/// Whether a request starts before another: pages, then what they need to look right.
fn rank(kind: Option<Kind>) -> u8 {
    match kind { None => 0, Some(Kind::Style) => 1, Some(Kind::Script) => 2, Some(Kind::Request) => 3, Some(Kind::Image) => 4, Some(Kind::Video) => 5 }
}

extern "C" fn net_thread(_: u64) -> ! {
    let mut jar = CookieJar::new();
    let mut links = web::Links::default();
    loop {
        if FORGET_COOKIES.swap(false, Ordering::AcqRel) { jar.clear(); links = web::Links::default(); }
        let next = {
            let mut requests = REQUESTS.lock();
            let first = requests.iter().enumerate().min_by_key(|(index, request)| (rank(request.kind), *index)).map(|(index, _)| index);
            let next = first.map(|index| requests.remove(index));
            // Under the lock, so a page that closes now either finds its
            // request in the list or sees that it is running.
            if let Some(request) = &next { netwire::CANCEL.store(false, Ordering::Release); BUSY_FOR.store(request.page, Ordering::Release); }
            next
        };
        let Some(request) = next else { crate::sched::sleep_ms(8); continue; };
        let answer = fetch(&request, &mut jar, &mut links);
        BUSY_FOR.store(0, Ordering::Release);
        ANSWERS.lock().push_back((request.page, request.id, answer));
    }
}

fn failed(url: &str, detail: String) -> Answer {
    Answer { content: Content::Failed(detail), url: url.to_string(), status: 0, media_type: String::new(), allow_origin: None }
}

fn media_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
        "html" | "htm" | "xhtml" => "text/html", "css" => "text/css", "js" | "mjs" => "text/javascript", "json" => "application/json",
        "png" => "image/png", "jpg" | "jpeg" => "image/jpeg", "gif" => "image/gif", "bmp" => "image/bmp", "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4", _ => "text/plain",
    }
}

fn unescape(path: &str) -> String {
    page::data_url(&format!("data:,{}", path)).map_or_else(|| path.to_string(), |(_, bytes)| String::from_utf8_lossy(&bytes).into_owned())
}

fn fetch(request: &Request, jar: &mut CookieJar, links: &mut web::Links) -> Answer {
    let url = &request.url;
    let (bytes, address, status, media_type, allow_origin) = if let Some(path) = url.strip_prefix("file://") {
        let path = unescape(path.split(['#', '?']).next().unwrap_or(path));
        match volume::load(&path) {
            Ok(bytes) => (bytes, url.clone(), 200, String::from(media_of(&path)), None),
            Err(error) => return failed(url, error),
        }
    } else {
        let Some(mut spec) = web::RequestSpec::get(url.split('#').next().unwrap_or(url)) else { return failed(url, String::from("Only https:// addresses are allowed")); };
        spec.method = request.method.clone();
        spec.body = request.body.as_ref().map(|body| body.as_bytes().to_vec());
        let accept = match request.kind {
            None => "text/html,application/xhtml+xml,application/xml;q=0.9,image/png,image/jpeg,*/*;q=0.8",
            Some(Kind::Image) => "image/png,image/jpeg,image/gif,image/svg+xml,image/bmp;q=0.9",
            Some(Kind::Style) => "text/css,*/*;q=0.1",
            _ => "*/*",
        };
        spec.headers.push((String::from("Accept"), String::from(accept)));
        crate::kprintln!("[web ] {} {}", spec.method, spec.url);
        match web::fetch_spec(&spec, jar, web::FETCH_BUDGET_MS, Some(links)) {
            Ok((response, last)) => {
                crate::kprintln!("[web ] HTTPS OK {} | {}", last.url, response.summary());
                let origin = response.header("access-control-allow-origin").map(str::to_string);
                let kind = response.header("content-type").unwrap_or("").to_string();
                (response.body, last.url, response.status, kind, origin)
            }
            Err(error) => {
                crate::kprintln!("[web ] HTTPS REFUSED {} | {}", spec.url, error);
                return failed(url, error);
            }
        }
    };
    let short = media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let picture = request.kind == Some(Kind::Image) || (request.kind.is_none() && short.starts_with("image/"));
    let content = if picture {
        match page::decode_picture(&bytes) { Some(image) => Content::Image(image), None => Content::Failed(String::from("This picture format is not supported")) }
    } else { Content::Bytes(bytes) };
    Answer { content, url: address, status, media_type, allow_origin }
}

/// Text of a document in the character set it names.
fn decode_text(bytes: Vec<u8>, media_type: &str) -> String {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    let kind = media_type.to_ascii_lowercase();
    let old = |text: &str| ["iso-8859-1", "iso-8859-15", "windows-1252", "latin1"].iter().any(|name| text.contains(&format!("charset={}", name)) || text.contains(&format!("charset=\"{}", name)));
    if old(&kind) || (!kind.contains("charset") && old(&head)) {
        // The block 0x80..0xA0 holds the signs people type most.
        const HIGH: [char; 32] = ['\u{20AC}', ' ', '\u{201A}', '\u{192}', '\u{201E}', '\u{2026}', '\u{2020}', '\u{2021}', '\u{2C6}', '\u{2030}', '\u{160}', '\u{2039}', '\u{152}', ' ', '\u{17D}', ' ',
            ' ', '\u{2018}', '\u{2019}', '\u{201C}', '\u{201D}', '\u{2022}', '\u{2013}', '\u{2014}', '\u{2DC}', '\u{2122}', '\u{161}', '\u{203A}', '\u{153}', ' ', '\u{17E}', '\u{178}'];
        return bytes.iter().map(|byte| if (0x80..0xA0).contains(byte) { HIGH[(*byte - 0x80) as usize] } else { *byte as char }).collect();
    }
    String::from_utf8(bytes).unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

// -- Page thread -----------------------------------------------------------

#[derive(Clone)]
struct Visit { url: String, post: Option<String>, title: String, scroll: i32 }

struct Tab {
    id: u64,
    private: bool,
    visits: Vec<Visit>,
    at: usize,
    page: Option<(u64, Page)>,
    /// The page that is on its way, and since when.
    coming: Option<(u64, Option<Page>, u64)>,
}

impl Tab {
    fn visit(&self) -> &Visit { &self.visits[self.at] }
}

struct Engine {
    tabs: Vec<Tab>,
    active: usize,
    next: u64,
    size: (i32, i32),
    fonts: Rc<Fonts>,
    painter: Painter,
    dark: bool,
    hover: Option<String>,
    found: (usize, usize),
    repaint: bool,
    /// Address and progress the window saw last.
    shown: Option<(u32, u32)>,
    announce: bool,
}

/// Forget the open requests of a page.
fn cancel(page: u64) {
    let mut requests = REQUESTS.lock();
    requests.retain(|request| request.page != page);
    if BUSY_FOR.load(Ordering::Acquire) == page { netwire::CANCEL.store(true, Ordering::Release); }
}

/// The address behind what someone typed.
fn typed(input: &str) -> Result<String, String> {
    let text = input.trim();
    if text.starts_with("about:") || text.starts_with("file://") { return Ok(text.to_string()); }
    if text.starts_with('/') { return Ok(format!("file://{}", text)); }
    if let Some(rest) = text.strip_prefix("http://") { return Ok(format!("https://{}", rest)); }
    if text.starts_with("https://") { return Ok(text.to_string()); }
    match address::classify(text) {
        Some(address::Target::Unsupported { scheme }) => Err(format!("Addresses that start with {}:// cannot be opened", scheme)),
        Some(address::Target::Url { .. }) => Ok(format!("https://{}", text)),
        _ => Ok(address::search_url(text)),
    }
}

impl Engine {
    fn id(&mut self) -> u64 { self.next += 1; self.next }

    fn tab(&mut self) -> Option<&mut Tab> { self.tabs.get_mut(self.active) }

    fn open_tab(&mut self, private: bool, url: String, show: bool) {
        if self.tabs.len() >= MAX_TABS { return; }
        let id = self.id();
        let at = if self.tabs.is_empty() { 0 } else { self.active + 1 };
        self.tabs.insert(at, Tab { id, private, visits: alloc::vec![Visit { url, post: None, title: String::new(), scroll: 0 }], at: 0, page: None, coming: None });
        if show || self.tabs.len() == 1 { self.active = at; self.repaint = true; self.hover = None; }
        self.load(at);
    }

    fn close_tab(&mut self, id: u64) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == id) else { return; };
        let tab = self.tabs.remove(index);
        for page in tab.page.iter().map(|(key, _)| *key).chain(tab.coming.iter().map(|(key, _, _)| *key)) { cancel(page); }
        if index < self.active || self.active >= self.tabs.len() { self.active = self.active.saturating_sub(1); }
        self.repaint = true;
        self.announce = true;
    }

    /// Go somewhere new in a tab.
    fn visit(&mut self, index: usize, url: String, post: Option<String>) {
        let Some(tab) = self.tabs.get_mut(index) else { return; };
        if let Some((_, page)) = &tab.page { tab.visits[tab.at].scroll = page.scroll.y; }
        if tab.visit().url != url || post.is_some() {
            tab.visits.truncate(tab.at + 1);
            if tab.visits.len() >= 64 { tab.visits.remove(0); }
            tab.visits.push(Visit { url, post, title: String::new(), scroll: 0 });
            tab.at = tab.visits.len() - 1;
        }
        self.load(index);
    }

    fn step(&mut self, by: isize) {
        let index = self.active;
        let Some(tab) = self.tab() else { return; };
        let Some(at) = tab.at.checked_add_signed(by).filter(|at| *at < tab.visits.len()) else { return; };
        if let Some((_, page)) = &tab.page { tab.visits[tab.at].scroll = page.scroll.y; }
        tab.at = at;
        self.load(index);
    }

    /// Fetch what the current visit of a tab names.
    fn load(&mut self, index: usize) {
        let key = self.id();
        let now = crate::net::now_ms();
        let Some(tab) = self.tabs.get_mut(index) else { return; };
        if let Some((old, _, _)) = tab.coming.take() { cancel(old); }
        let visit = tab.visit().clone();
        self.announce = true;
        if let Some(name) = visit.url.strip_prefix("about:") {
            let private = tab.private;
            let html = {
                let mut library = LIBRARY.lock();
                match name.split('#').next().unwrap_or("") {
                    "history" => pages::history(&library.history),
                    "bookmarks" => pages::bookmarks(&library.bookmarks),
                    "clear-history" => { library.history.clear(); library.changed = true; pages::history(&[]) }
                    _ => pages::start(&library.bookmarks, &library.history, private),
                }
            };
            self.show(index, key, &html, &visit.url);
            return;
        }
        tab.coming = Some((key, None, now));
        let method = String::from(if visit.post.is_some() { "POST" } else { "GET" });
        REQUESTS.lock().push(Request { page: key, id: 0, kind: None, url: visit.url, method, body: visit.post });
    }

    fn build(&self, html: &str, url: &str) -> Page {
        Page::new(html, url, self.fonts.clone(), self.size.0, self.size.1, self.dark)
    }

    /// Show a page that is complete as it is.
    fn show(&mut self, index: usize, key: u64, html: &str, url: &str) {
        let page = self.build(html, url);
        self.install(index, key, page);
    }

    /// Replace what a tab shows.
    fn install(&mut self, index: usize, key: u64, mut page: Page) {
        let Some(tab) = self.tabs.get_mut(index) else { return; };
        let visit = &mut tab.visits[tab.at];
        if visit.scroll > 0 { page.wheel(-1, -1, visit.scroll); }
        if let Some((old, _)) = tab.page.replace((key, page)) { cancel(old); }
        tab.coming = None;
        if index == self.active { self.painter.reset(); self.repaint = true; self.hover = None; self.found = (0, 0); }
        self.announce = true;
    }

    /// The document of a page arrived.
    fn arrived(&mut self, index: usize, key: u64, answer: Answer) {
        let kind = answer.media_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
        let fragment = self.tabs[index].visit().url.split_once('#').map(|(_, id)| id.to_string());
        let url = match fragment { Some(id) if !answer.url.contains('#') => format!("{}#{}", answer.url, id), _ => answer.url.clone() };
        let page = match answer.content {
            Content::Failed(detail) => {
                // A page that was cancelled on purpose needs no message.
                let tab = &self.tabs[index];
                let html = pages::error(&tab.visit().url, &detail);
                let url = tab.visit().url.clone();
                self.build(&html, &url)
            }
            Content::Image(image) => { let mut page = self.build(&pages::media(&url, false), &url); page.supply_image("about:self", image); page }
            Content::Bytes(bytes) => {
                let head = &bytes[..bytes.len().min(16)];
                if kind == "video/mp4" || head.get(4..8) == Some(b"ftyp") {
                    let mut page = self.build(&pages::media(&url, true), &url);
                    page.supply_video(bytes);
                    page
                } else if kind.contains("html") || (kind.is_empty() && head.trim_ascii_start().starts_with(b"<")) {
                    let text = decode_text(bytes, &answer.media_type);
                    self.build(&text, &url)
                } else if kind.starts_with("text/") || kind.contains("json") || kind.contains("xml") || kind.contains("javascript") || kind.is_empty() {
                    let text = decode_text(bytes, &answer.media_type);
                    self.build(&pages::plain(&url, &text), &url)
                } else {
                    let html = save(&url, &bytes);
                    self.build(&html, &url)
                }
            }
        };
        let good = answer.status != 0;
        let title = page.title.clone();
        let tab = &mut self.tabs[index];
        if good {
            tab.visits[tab.at].url = url.clone();
            tab.visits[tab.at].title = title.clone();
            if !tab.private && !url.starts_with("file:") { remember(&url, &title); }
        }
        let since = tab.coming.as_ref().map_or(0, |(_, _, since)| *since);
        tab.coming = Some((key, Some(page), since));
        self.announce = true;
    }

    fn go(&mut self, go: Option<Go>) {
        let Some(go) = go else { return; };
        if go.new_tab {
            let private = self.tab().is_some_and(|tab| tab.private);
            self.open_tab(private, go.url, true);
        } else { self.visit(self.active, go.url, go.post); }
    }

    fn page(&mut self) -> Option<&mut Page> { self.tabs.get_mut(self.active)?.page.as_mut().map(|(_, page)| page) }

    fn order(&mut self, order: Order) {
        match order {
            Order::Go(text) => match typed(&text) {
                Ok(url) => self.visit(self.active, url, None),
                Err(detail) => { let key = self.id(); let html = pages::error(&text, &detail); self.show(self.active, key, &html, "about:error"); }
            },
            Order::NewTab { private, address } => {
                let url = address.map_or_else(|| String::from("about:start"), |text| typed(&text).unwrap_or_else(|_| String::from("about:start")));
                self.open_tab(private, url, true);
            }
            Order::CloseTab(id) => self.close_tab(id),
            Order::ShowTab(id) => if let Some(index) = self.tabs.iter().position(|tab| tab.id == id) {
                if index != self.active { self.active = index; self.repaint = true; self.hover = None; self.found = (0, 0); self.painter.reset(); }
                self.announce = true;
            },
            Order::Size(width, height) => { self.size = (width.max(1), height.max(1)); self.repaint = true; }
            Order::Back => self.step(-1),
            Order::Forward => self.step(1),
            Order::Reload => self.load(self.active),
            Order::Stop => if let Some((key, page, _)) = self.tab().and_then(|tab| tab.coming.take()) {
                cancel(key);
                if let Some(page) = page { self.install(self.active, key, page); }
                self.announce = true;
            } else if let Some(key) = self.tab().and_then(|tab| tab.page.as_ref()).map(|(key, _)| *key) { cancel(key); },
            Order::Hover(x, y) => if let Some((_, link)) = self.page().map(|page| page.hover(x, y)) {
                if link != self.hover { self.hover = link; self.announce = true; }
            },
            Order::Press(x, y) => { let go = self.page().and_then(|page| page.press(x, y)); self.go(go); self.announce = true; }
            Order::Drag(x, y) => { if let Some(page) = self.page() { page.drag(x, y); } }
            Order::Release => { if let Some(page) = self.page() { page.release(); } }
            Order::Wheel(x, y, distance) => { if let Some(page) = self.page() { page.wheel(x, y, distance); } }
            Order::Alternate(x, y) => {
                let go = self.page().and_then(|page| page.link_at(x, y));
                if let Some(go) = go { let private = self.tab().is_some_and(|tab| tab.private); self.open_tab(private, go.url, false); }
            }
            Order::Key(key) => { let go = self.page().and_then(|page| page.key(key)); self.go(go); }
            Order::Find(text) => { self.found = self.page().map_or((0, 0), |page| page.look_for(&text)); self.announce = true; }
            Order::FindNext(back) => { self.found = self.page().map_or((0, 0), |page| page.next_match(back)); self.announce = true; }
            Order::Dark(dark) => if dark != self.dark { self.dark = dark; self.announce = true; for tab in &mut self.tabs { if let Some((_, page)) = &mut tab.page { page.set_dark(dark); } } },
            Order::Quit => {
                while let Some(tab) = self.tabs.first() { let id = tab.id; self.close_tab(id); }
                self.painter.reset();
                self.hover = None;
                FORGET_COOKIES.store(true, Ordering::Release);
                let old = (FRAME.lock().take(), SPARE.lock().take(), STATE.lock().take());
                drop(old);
            }
        }
    }

    /// Send what the pages asked for.
    fn collect(&mut self) {
        for tab in &mut self.tabs {
            let pages = tab.page.iter_mut().map(|(key, page)| (*key, page)).chain(tab.coming.iter_mut().filter_map(|(key, page, _)| page.as_mut().map(|page| (*key, page))));
            for (key, page) in pages {
                let wants = page.take_wants();
                if !wants.is_empty() {
                    let mut requests = REQUESTS.lock();
                    for want in wants { requests.push(Request { page: key, id: want.id, kind: Some(want.kind), url: want.url, method: want.method, body: want.body }); }
                }
                for line in page.log.drain(..) { crate::kprintln!("[js  ] {}", line); }
            }
        }
    }

    fn answers(&mut self) -> bool {
        let mut any = false;
        while let Some((key, id, answer)) = { let next = ANSWERS.lock().pop_front(); next } {
            any = true;
            for index in 0..self.tabs.len() {
                let tab = &mut self.tabs[index];
                if let Some((page, content, _)) = &mut tab.coming {
                    if *page == key {
                        match content { Some(content) => content.answer(id, answer), None => self.arrived(index, key, answer) }
                        break;
                    }
                }
                if let Some((page, content)) = &mut tab.page { if *page == key { content.answer(id, answer); break; } }
            }
        }
        any
    }

    /// Put pages on screen that are ready to be seen.
    fn ready(&mut self) {
        let now = crate::net::now_ms();
        for index in 0..self.tabs.len() {
            let done = matches!(&self.tabs[index].coming, Some((_, Some(page), since)) if !page.styling() || now.saturating_sub(*since) > STYLE_WAIT_MS);
            if !done { continue; }
            if let Some((key, Some(page), _)) = self.tabs[index].coming.take() { self.install(index, key, page); }
        }
    }

    fn paint(&mut self) {
        let (width, height) = self.size;
        let count = width as usize * height as usize;
        let mut pixels = SPARE.lock().take().unwrap_or_default();
        if pixels.len() != count {
            pixels = Vec::new();
            if pixels.try_reserve_exact(count).is_err() { return; }
            pixels.resize(count, 0xFF10_1010);
        }
        let Some((_, page)) = self.tabs.get_mut(self.active).and_then(|tab| tab.page.as_mut()) else {
            pixels.fill(0xFF10_1010);
            publish(Frame { pixels, width, height });
            return;
        };
        page.resize(width, height);
        page.paint(&mut self.painter, &mut Canvas { pixels: &mut pixels, width, height });
        publish(Frame { pixels, width, height });
    }

    fn announce(&mut self) {
        let mut state = State { active: self.active, hover: self.hover.clone(), found: self.found, dark: self.dark, ..State::default() };
        for tab in &self.tabs {
            let visit = tab.visit();
            let page = tab.page.as_ref().map(|(_, page)| page);
            let title = if tab.coming.is_some() { visit.title.clone() } else { page.map(|page| page.title.clone()).unwrap_or_default() };
            state.tabs.push(TabState { id: tab.id, title, url: visit.url.clone(), private: tab.private,
                loading: tab.coming.is_some() || page.is_some_and(|page| { let (done, total) = page.progress(); done < total }) });
        }
        if let Some(tab) = self.tabs.get(self.active) {
            state.back = tab.at > 0;
            state.forward = tab.at + 1 < tab.visits.len();
            state.progress = progress(tab);
            state.editing = tab.page.as_ref().is_some_and(|(_, page)| page.editing());
        }
        let old = STATE.lock().replace(state);
        drop(old);
    }
}

/// Finished and total steps of the active load; the document itself counts as two.
fn progress(tab: &Tab) -> (u32, u32) {
    let page = match &tab.coming { Some((_, None, _)) => return (1, 8), Some((_, Some(page), _)) => page, None => match &tab.page { Some((_, page)) => page, None => return (0, 0) } };
    let (done, total) = page.progress();
    if done == total { (0, 0) } else { (done + 2, total + 2) }
}

fn publish(frame: Frame) {
    let old = FRAME.lock().replace(frame);
    if let Some(old) = old { give_back(old.pixels); }
}

/// Add a page to the history, once.
fn remember(url: &str, title: &str) {
    let mut library = LIBRARY.lock();
    library.history.retain(|(other, _)| other != url);
    if library.history.len() >= MAX_HISTORY { library.history.remove(0); }
    library.history.push((url.to_string(), title.to_string()));
    library.changed = true;
}

/// Keep a file the browser cannot show. Returns the page that says so.
fn save(url: &str, bytes: &[u8]) -> String {
    let name: String = url.split(['?', '#']).next().unwrap_or("").rsplit('/').next().unwrap_or("").chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') { ch } else { '-' }).take(80).collect();
    let name = if name.trim_matches('.').is_empty() { String::from("download") } else { name };
    let folder = format!("{}/Downloads", volume::home());
    if volume::list(&folder).is_err() { let _ = volume::make_directory(&folder); }
    let taken: Vec<String> = volume::list(&folder).map(|entries| entries.into_iter().map(|entry| entry.name).collect()).unwrap_or_default();
    let mut unique = name.clone();
    let mut number = 2;
    while taken.contains(&unique) { unique = format!("{}-{}", number, name); number += 1; }
    let path = format!("{}/{}", folder, unique);
    match volume::save(&path, bytes) { Ok(()) => pages::saved(&unique, &path), Err(error) => pages::error(url, &error) }
}

extern "C" fn page_thread(_: u64) -> ! {
    let mut engine = Engine {
        tabs: Vec::new(), active: 0, next: 0, size: (800, 600), fonts: Rc::new(Fonts::new()), painter: Painter::new(), dark: true,
        hover: None, found: (0, 0), repaint: false, shown: None, announce: false,
    };
    let mut last = crate::net::now_ms();
    loop {
        let mut busy = false;
        while let Some(order) = { let next = ORDERS.lock().pop_front(); next } { busy = true; engine.order(order); }
        if engine.tabs.is_empty() { ANSWERS.lock().clear(); last = crate::net::now_ms(); crate::sched::sleep_ms(30); continue; }
        busy |= engine.answers();
        engine.collect();
        engine.ready();
        let now = crate::net::now_ms();
        let elapsed = now.saturating_sub(last);
        if elapsed >= 16 {
            last = now;
            // A long pause is not made up for all at once.
            let elapsed = elapsed.min(250);
            let go = engine.page().and_then(|page| { page.tick(elapsed); page.follow() });
            engine.go(go);
            engine.collect();
        }
        let dirty = engine.page().is_some_and(|page| page.dirty());
        if engine.repaint || dirty {
            engine.repaint = false;
            engine.paint();
            engine.collect();
            busy = true;
        }
        let progress = engine.tabs.get(engine.active).map(progress);
        if engine.announce || progress != engine.shown {
            engine.announce = false;
            engine.shown = progress;
            engine.announce();
        }
        if !busy { crate::sched::sleep_ms(if engine.page().is_some_and(|page| page.lively()) { 4 } else { 10 }); }
    }
}
