//! Browser tabs, local pages and the state for one HTTPS page.
//!
//! Local pages are compiled in. Public targets are allowed only as HTTPS: the
//! browser records a pending request, the kernel fetch path runs DNS, TCP and
//! verified TLS, then `finish_request` stores either rendered text or a clear
//! failure. Non-HTTPS targets fail immediately and never fall back.
use super::address::{self, looks_like_host, Target};
use super::html;
use super::image::Image;
use super::js;
use super::layout::Layout;
use alloc::string::{String, ToString};
use alloc::{format, vec, vec::Vec};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RemotePhase {
    None,
    Pending,
    Ready,
    Failed,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HttpRequest {
    pub url: String,
    pub host: String,
    pub port: u16,
    pub path: String,
}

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
    Remote,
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
            s if s.starts_with("https://") => Self::Remote,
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
            Self::WebDenied => "HTTPS required",
            Self::Remote => "Remote page",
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
            Self::Remote => "",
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
    pub remote_phase: RemotePhase,
    pub request: Option<HttpRequest>,
    pub remote_url: String,
    remote_host: String,
    remote_port: u16,
    remote_path: String,
    pub remote_title: String,
    pub remote_error: String,
    pub remote_text: Vec<u8>,
    pub remote_layout: Option<Layout>,
    pub remote_html: Option<String>,
    pub remote_images: Vec<(String, Image)>,
    pub remote_runtime: Option<js::Runtime>,
    pub remote_script_error: String,
    pub remote_js_log: Vec<String>,
    pub remote_width: i32,
    pub focus_node: Option<usize>,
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
            remote_phase: RemotePhase::None,
            request: None,
            remote_url: String::new(),
            remote_host: String::new(),
            remote_port: 0,
            remote_path: String::new(),
            remote_title: String::new(),
            remote_error: String::new(),
            remote_text: Vec::new(),
            remote_layout: None,
            remote_html: None,
            remote_images: Vec::new(),
            remote_runtime: None,
            remote_script_error: String::new(),
            remote_js_log: Vec::new(),
            remote_width: 0,
            focus_node: None,
        }
    }

    pub fn is_error(&self) -> bool {
        self.page().error()
            || (self.page() == Page::Remote && self.remote_phase == RemotePhase::Failed)
    }

    pub fn display_title(&self) -> &str {
        if self.page() == Page::Remote && !self.remote_title.is_empty() {
            &self.remote_title
        } else {
            self.page().title()
        }
    }

    pub fn display_url(&self) -> &str {
        if self.page() == Page::Remote {
            &self.remote_url
        } else {
            self.page().url()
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
        self.remote_phase = RemotePhase::None;
        self.request = None;
        self.remote_url.clear();
        self.remote_host.clear();
        self.remote_port = 0;
        self.remote_path.clear();
        self.remote_title.clear();
        self.remote_error.clear();
        self.remote_text.clear();
        self.remote_layout = None;
        self.remote_html = None;
        self.remote_images.clear();
        self.remote_runtime = None;
        self.remote_script_error.clear();
        self.remote_js_log.clear();
        self.remote_width = 0;
        self.focus_node = None;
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
impl Tab {
    pub fn rebuild_layout(&mut self) {
        let width = self.remote_width.max(1);
        let Some(runtime) = self.remote_runtime.as_ref() else {
            return;
        };
        let layout = Layout::build_document(runtime.document(), &self.remote_images, width);
        self.remote_layout = Some(layout);
    }

    pub fn page_click_node(&mut self, node: usize) {
        let (target, errors, logs) = {
            let Some(runtime) = self.remote_runtime.as_mut() else {
                return;
            };
            let target = runtime.click_target(node);
            let errors = runtime.dispatch_click(node);
            let logs = runtime.take_logs();
            (target, errors, logs)
        };
        self.focus = Focus::Page;
        self.focus_node = target;
        self.remote_js_log.extend(logs);
        self.remote_script_error = errors
            .first()
            .map(|error| error.message.clone())
            .unwrap_or_default();
        self.rebuild_layout();
    }

    pub fn activate_focus_node(&mut self) {
        let Some(node) = self.focus_node else {
            return;
        };
        let (errors, logs) = {
            let Some(runtime) = self.remote_runtime.as_mut() else {
                return;
            };
            let errors = runtime.activate_focus(node);
            let logs = runtime.take_logs();
            (errors, logs)
        };
        self.remote_js_log.extend(logs);
        self.remote_script_error = errors
            .first()
            .map(|error| error.message.clone())
            .unwrap_or_default();
        self.rebuild_layout();
    }

    pub fn focus_node_is_editable(&self) -> bool {
        match (self.remote_runtime.as_ref(), self.focus_node) {
            (Some(runtime), Some(node)) => runtime.node_is_editable(node),
            _ => false,
        }
    }

    pub fn page_press_key(&mut self, key: u8, shift: bool) {
        let Some(node) = self.focus_node else {
            return;
        };
        let (errors, logs) = {
            let Some(runtime) = self.remote_runtime.as_mut() else {
                return;
            };
            let errors = runtime.press_key(node, key, shift);
            let logs = runtime.take_logs();
            (errors, logs)
        };
        self.remote_js_log.extend(logs);
        self.remote_script_error = errors
            .first()
            .map(|error| error.message.clone())
            .unwrap_or_default();
        self.rebuild_layout();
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

    fn arm_remote(&mut self, host: String, port: u16, path: String, url: String) {
        let tab = self.tab();
        tab.reset();
        tab.remote_phase = RemotePhase::Pending;
        tab.remote_url = url.clone();
        tab.remote_host = host.clone();
        tab.remote_port = port;
        tab.remote_path = path.clone();
        tab.remote_title = host.clone();
        tab.request = Some(HttpRequest {
            url,
            host,
            port,
            path,
        });
        tab.focus = Focus::Page;
    }

    fn start_https(&mut self, host: String, port: u16, path: String, url: String) {
        if self.current().page() != Page::Remote {
            let tab = self.tab();
            tab.history.truncate(tab.position + 1);
            if tab.history.len() == 64 {
                tab.history.remove(0);
            }
            tab.history.push(Page::Remote);
            tab.position = tab.history.len() - 1;
        }
        self.arm_remote(host, port, path, url);
    }

    fn show_remote_failure(&mut self, url: String, title: &str, detail: String) {
        if self.current().page() != Page::Remote {
            let tab = self.tab();
            tab.history.truncate(tab.position + 1);
            if tab.history.len() == 64 {
                tab.history.remove(0);
            }
            tab.history.push(Page::Remote);
            tab.position = tab.history.len() - 1;
        }
        let tab = self.tab();
        tab.reset();
        tab.remote_phase = RemotePhase::Failed;
        tab.remote_url = url;
        tab.remote_title = title.to_string();
        tab.remote_error = detail;
        tab.focus = Focus::Page;
    }

    fn submit(&mut self, input: &str) {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed.starts_with("about:") {
            let page = Page::resolve(trimmed);
            self.navigate(page);
            return;
        }
        if !trimmed.contains("://") && !looks_like_host(trimmed) {
            if let Some(colon) = trimmed.find(':') {
                let scheme = &trimmed[..colon];
                if !scheme.is_empty()
                    && scheme.as_bytes()[0].is_ascii_alphabetic()
                    && scheme
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'-' || b == b'.')
                {
                    self.show_remote_failure(
                        trimmed.to_string(),
                        "Unsupported address",
                        format!(
                            "The '{}' scheme is blocked; only https:// is allowed",
                            scheme.to_ascii_lowercase()
                        ),
                    );
                    return;
                }
            }
        }
        let Some(target) = address::classify(input) else {
            return;
        };
        match target {
            Target::SecureUrl { host, port, path } => {
                let authority = if port == 443 {
                    host.clone()
                } else {
                    format!("{}:{}", host, port)
                };
                let url = format!("https://{}{}", authority, path);
                self.start_https(host, port, path, url);
            }
            Target::Url { .. } => {
                let shown = input.trim().to_string();
                self.show_remote_failure(
                    shown,
                    "HTTPS required",
                    String::from(
                        "Plain HTTP is blocked; use https:// so the certificate can be verified. No insecure fallback is made.",
                    ),
                );
            }
            Target::Search { query } => {
                let url = address::search_url(&query);
                match address::classify(&url) {
                    Some(Target::SecureUrl { host, port, path }) => {
                        self.start_https(host, port, path, url);
                    }
                    _ => self.show_remote_failure(
                        url,
                        "Search unavailable",
                        String::from("The search page could not be formed as an HTTPS address"),
                    ),
                }
            }
            Target::Unsupported { scheme } => {
                let shown = input.trim().to_string();
                self.show_remote_failure(
                    shown,
                    "Unsupported address",
                    format!("The '{}' scheme is blocked; only https:// is allowed", scheme),
                );
            }
        }
    }

    /// Take the next pending HTTPS request for the kernel fetch path.
    pub fn pending_request(&mut self) -> Option<(usize, u64, HttpRequest)> {
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            if tab.page() == Page::Remote && tab.remote_phase == RemotePhase::Pending {
                if let Some(request) = tab.request.take() {
                    return Some((index, tab.generation, request));
                }
            }
        }
        None
    }

    /// Store the fetch result. Stale generations are ignored, so a cancelled or
    /// closed tab can never receive a late page.
    pub fn finish_request(
        &mut self,
        index: usize,
        generation: u64,
        result: Result<(String, Vec<u8>), (String, String)>,
    ) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if tab.generation != generation
            || tab.page() != Page::Remote
            || tab.remote_phase != RemotePhase::Pending
        {
            return;
        }
        match result {
            Ok((title, text)) => {
                tab.remote_title = title;
                tab.remote_text = text;
                tab.remote_error.clear();
                tab.remote_layout = None;
                tab.remote_html = None;
                tab.remote_images.clear();
                tab.remote_runtime = None;
                tab.remote_script_error.clear();
                tab.remote_js_log.clear();
                tab.focus_node = None;
                tab.remote_phase = RemotePhase::Ready;
                tab.scroll = 0;
            }
            Err((title, detail)) => {
                tab.remote_title = title;
                tab.remote_error = detail;
                tab.remote_text.clear();
                tab.remote_layout = None;
                tab.remote_html = None;
                tab.remote_images.clear();
                tab.remote_runtime = None;
                tab.remote_script_error.clear();
                tab.remote_js_log.clear();
                tab.focus_node = None;
                tab.remote_phase = RemotePhase::Failed;
            }
        }
    }

    /// Store a fetched HTML page and lay it out for the current viewport width.
    /// Text-only results keep using `finish_request`.
    pub fn finish_page(
        &mut self,
        index: usize,
        generation: u64,
        title: String,
        text: Vec<u8>,
        html: Option<String>,
        images: Vec<(String, Image)>,
        width: i32,
    ) {
        self.finish_page_with_scripts(index, generation, title, text, html, images, width, Vec::new());
    }

    /// Store a fetched HTML page, run its scripts with a hard budget, then lay
    /// out the resulting DOM for the current viewport width.
    pub fn finish_page_with_scripts(
        &mut self,
        index: usize,
        generation: u64,
        title: String,
        text: Vec<u8>,
        html: Option<String>,
        images: Vec<(String, Image)>,
        width: i32,
        scripts: Vec<js::Script>,
    ) {
        self.finish_page_with_scripts_and_fetches(
            index, generation, title, text, html, images, width, scripts, Vec::new(),
        );
    }

    /// Store a fetched HTML page with prefetched `fetch()` resources, run its
    /// scripts with a hard budget, then lay out the resulting DOM.
    pub fn finish_page_with_scripts_and_fetches(
        &mut self,
        index: usize,
        generation: u64,
        title: String,
        text: Vec<u8>,
        html: Option<String>,
        images: Vec<(String, Image)>,
        width: i32,
        scripts: Vec<js::Script>,
        fetches: Vec<(String, String, u16)>,
    ) {
        let Some(tab) = self.tabs.get_mut(index) else {
            return;
        };
        if tab.generation != generation
            || tab.page() != Page::Remote
            || tab.remote_phase != RemotePhase::Pending
        {
            return;
        }
        let mut runtime = html.as_ref().map(|source| {
            let mut runtime = js::Runtime::new(html::parse(source), &tab.remote_url);
            runtime.set_viewport(width.max(1) as usize, 600);
            runtime
        });
        let mut script_error = String::new();
        let mut logs = Vec::new();
        if let Some(runtime) = runtime.as_mut() {
            for (url, body, status) in fetches {
                runtime.add_fetch_resource(&url, &body, status);
            }
            let errors = runtime.run_scripts(&scripts);
            if let Some(error) = errors.first() {
                script_error = error.message.clone();
            }
            logs.extend(runtime.take_logs());
        }
        let layout = runtime
            .as_ref()
            .map(|runtime| Layout::build_document(runtime.document(), &images, width))
            .or_else(|| html.as_ref().map(|source| Layout::build(source, &images, width)));
        tab.remote_title = title;
        tab.remote_text = text;
        tab.remote_error.clear();
        tab.remote_html = html;
        tab.remote_images = images;
        tab.remote_runtime = runtime;
        tab.remote_script_error = script_error;
        tab.remote_js_log = logs;
        tab.remote_width = width;
        tab.focus_node = None;
        tab.remote_layout = layout;
        tab.remote_phase = RemotePhase::Ready;
        tab.scroll = 0;
    }

    /// Focus the clickable target for a clicked DOM node and run its handlers.
    pub fn page_click_node(&mut self, node: usize) {
        self.tab().page_click_node(node);
    }

    /// Activate the focused DOM node through the existing Enter key path.
    pub fn activate_focus_node(&mut self) {
        self.tab().activate_focus_node();
    }

    /// Feed a printable or editing key to the focused DOM form field.
    pub fn page_press_key(&mut self, key: u8, shift: bool) {
        self.tab().page_press_key(key, shift);
    }

    pub fn take_js_log(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for tab in &mut self.tabs {
            out.append(&mut tab.remote_js_log);
        }
        out
    }

    fn reload_remote(&mut self) {
        let (host, port, path, url) = {
            let tab = self.current();
            (
                tab.remote_host.clone(),
                tab.remote_port,
                tab.remote_path.clone(),
                tab.remote_url.clone(),
            )
        };
        if host.is_empty() || port == 0 || !url.starts_with("https://") {
            // An immediately blocked address has no request to retry; keep
            // its error visible instead of blanking the tab.
            return;
        }
        self.arm_remote(host, port, path, url);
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
                let current_url = {
                    let t = self.current();
                    if page == Page::Remote {
                        t.remote_url.clone()
                    } else {
                        page.url().to_string()
                    }
                };
                let t = self.tab();
                t.erase();
                t.focus = Focus::Address;
                if t.edit.try_reserve_exact(512).is_ok() {
                    t.edit.extend_from_slice(current_url.as_bytes());
                    t.selected = true;
                }
            }
            18 => {
                if page == Page::Remote {
                    self.reload_remote();
                } else {
                    self.tab().reset();
                    if page.error() {
                        self.status = page.title();
                    }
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
            8 if focus == Focus::Page && !self.current().focus_node_is_editable() => {
                self.navigate(Page::History)
            }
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
                let input = self.current().input().to_string();
                self.submit(&input);
            }
            13 if page == Page::Remote
                && focus == Focus::Page
                && self.current().focus_node.is_some() =>
            {
                self.activate_focus_node();
            }
            13 if self.current().is_error() => self.status = "Error details shown above",
            b if page == Page::Remote
                && focus == Focus::Page
                && self.current().focus_node_is_editable()
                && (b == 8 || b == 127 || (32..=126).contains(&b)) =>
            {
                self.page_press_key(b, shift);
            }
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
                } else if page == Page::Remote {
                    let lines = if let Some(layout) = &t.remote_layout {
                        layout.scroll_lines()
                    } else {
                        t.remote_text.iter().filter(|b| **b == b'\n').count()
                    };
                    t.scroll = if key == b'j' {
                        (t.scroll + 1).min(lines.saturating_sub(1))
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
