//! One open web page: document, scripts, resources, scrolling and input.
//!
//! A page never touches the network. It lists what it needs in
//! [`Page::take_wants`], gets every answer through [`Page::answer`] and tells
//! its owner where to go next with a [`Go`].

use super::css::Pointer;
use super::face::{Fonts, PX};
use super::html::{self, Document};
use super::image::{self, Image};
use super::js::{self, Runtime};
use super::layout::{Command, Layout};
use super::media::Player;
use super::paint::{self, Canvas, Frames, Painter, Scroll};
use super::{http, overlay, svg};
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Most pictures, style sheets and scripts of one page.
const MAX_IMAGES: usize = 120;
const MAX_SHEETS: usize = 24;
const MAX_SCRIPTS: usize = 40;
/// Pixels one arrow key scrolls.
const LINE: i32 = 56;
/// Width of the area at the right edge that belongs to the scroll bar.
pub const BAR: i32 = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind { Style, Script, Image, Request, Video }

/// Something the page needs from the network.
pub struct Want {
    pub id: u32,
    pub kind: Kind,
    pub url: String,
    pub method: String,
    pub body: Option<String>,
}

pub enum Content {
    Bytes(Vec<u8>),
    Image(Image),
    Failed(String),
}

pub struct Answer {
    pub content: Content,
    /// Address after redirects.
    pub url: String,
    pub status: u16,
    pub media_type: String,
    pub allow_origin: Option<String>,
}

/// Where a click, a form or a script leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Go { pub url: String, pub post: Option<String>, pub new_tab: bool }

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Char(u8), Enter, Tab, Backspace, Delete, Escape,
    Up, Down, Left, Right, Home, End, PageUp, PageDown,
}

enum Job { Style(usize), Script(usize), Image(String), Request(u32), Video(usize) }

/// The open list of a `<select>`.
struct Popup { node: usize, options: Vec<(usize, String)>, area: (i32, i32, i32, i32), first: usize, at: usize }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Grab { None, Bar(i32), Video(usize), Range(usize) }

pub struct Page {
    pub url: String,
    base: String,
    pub title: String,
    js: Runtime,
    pub scroll: Scroll,
    width: i32,
    height: i32,
    frames: Frames,
    players: BTreeMap<usize, Player>,
    failed: BTreeMap<usize, String>,
    wants: Vec<Want>,
    jobs: BTreeMap<u32, Job>,
    next_job: u32,
    done: u32,
    asked: BTreeSet<String>,
    seen: BTreeSet<usize>,
    scanned: u64,
    sheets: usize,
    scripts: Vec<Option<js::Script>>,
    scripts_open: usize,
    scripts_ran: bool,
    popup: Option<Popup>,
    grab: Grab,
    /// Pointer position, or off the page.
    at: Option<(i32, i32)>,
    fragment: Option<String>,
    pub find: String,
    matches: Vec<(i32, i32, i32, i32)>,
    match_at: usize,
    dirty: bool,
    pub log: Vec<String>,
}

/// Decode any supported picture.
pub fn decode_picture(bytes: &[u8]) -> Option<Image> {
    let head = &bytes[..bytes.len().min(512)];
    let text = head.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'<')
        || head.starts_with(&[0xEF, 0xBB, 0xBF]);
    if text { svg::decode(bytes) } else { image::decode(bytes).ok() }
}

/// The bytes of a `data:` address.
pub fn data_url(url: &str) -> Option<(String, Vec<u8>)> {
    let (meta, payload) = url.strip_prefix("data:")?.split_once(',')?;
    let mut raw = Vec::with_capacity(payload.len());
    let bytes = payload.as_bytes();
    let digit = |byte: u8| (byte as char).to_digit(16).map(|digit| digit as u8);
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            if let (Some(high), Some(low)) = (bytes.get(at + 1).copied().and_then(digit), bytes.get(at + 2).copied().and_then(digit)) {
                raw.push(high * 16 + low);
                at += 3;
                continue;
            }
        }
        raw.push(bytes[at]);
        at += 1;
    }
    if !meta.ends_with("base64") { return Some((meta.to_string(), raw)); }
    let (mut out, mut buffer, mut bits) = (Vec::with_capacity(raw.len() / 4 * 3), 0u32, 0);
    for byte in raw {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A', b'a'..=b'z' => byte - b'a' + 26, b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62, b'/' | b'_' => 63, _ => continue,
        };
        buffer = buffer << 6 | value as u32;
        bits += 6;
        if bits >= 8 { bits -= 8; out.push((buffer >> bits) as u8); }
    }
    Some((meta.to_string(), out))
}

/// Resolve an address against a page. `file:` pages may use neighbours only.
pub fn resolve(base: &str, reference: &str) -> Option<String> {
    let reference = reference.trim();
    let lower: String = reference.chars().take(12).collect::<String>().to_ascii_lowercase();
    if reference.is_empty() || ["javascript:", "mailto:", "tel:", "blob:"].iter().any(|scheme| lower.starts_with(scheme)) { return None; }
    if lower.starts_with("data:") || lower.starts_with("about:start") || lower.starts_with("about:blank") || lower.starts_with("about:self")
        || (lower.starts_with("about:") && base.starts_with("about:")) { return Some(reference.to_string()); }
    if lower.starts_with("file:") { return base.starts_with("file:").then(|| reference.to_string()); }
    // Nothing is fetched without encryption; most hosts answer both ways.
    if let Some(rest) = reference.strip_prefix("http://") { return Some(format!("https://{}", rest)); }
    if lower.starts_with("https://") { return Some(reference.split('#').next().unwrap_or(reference).to_string()); }
    if base.starts_with("about:") { return None; }
    http::resolve_redirect_url(base, reference)
}

/// Rewrite every `url()` of a style sheet so it no longer depends on the
/// address of the sheet, and take out its `@import` rules.
pub fn localize(css: &str, base: &str) -> (String, Vec<String>) {
    let mut out = String::with_capacity(css.len());
    let mut imports = Vec::new();
    let mut rest = css;
    while let Some(at) = rest.find("@import") {
        let Some(end) = rest[at..].find(';') else { break; };
        let rule = &rest[at + 7..at + end];
        let name = rule.trim().trim_start_matches("url(").trim_start_matches(['"', '\'']);
        let name = &name[..name.find(['"', '\'', ')', ' ']).unwrap_or(name.len())];
        if let Some(url) = resolve(base, name) { imports.push(url); }
        out.push_str(&rest[..at]);
        rest = &rest[at + end + 1..];
    }
    out.push_str(rest);
    let css = out;
    let mut out = String::with_capacity(css.len());
    let mut rest = css.as_str();
    while let Some(at) = rest.find("url(") {
        out.push_str(&rest[..at + 4]);
        rest = &rest[at + 4..];
        let trimmed = rest.trim_start();
        let quote = trimmed.chars().next().filter(|ch| matches!(ch, '"' | '\''));
        let (name, after) = match quote {
            Some(quote) => match trimmed[1..].find(quote) { Some(end) => (&trimmed[1..1 + end], &trimmed[end + 2..]), None => break },
            None => match trimmed.find(')') { Some(end) => (trimmed[..end].trim(), &trimmed[end..]), None => break },
        };
        let full = if name.starts_with("data:") || name.starts_with('#') { None } else { resolve(base, name) };
        out.push('"');
        out.push_str(full.as_deref().unwrap_or(name));
        out.push('"');
        rest = after;
    }
    out.push_str(rest);
    (out, imports)
}

fn encode(text: &str, out: &mut String) {
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(byte as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{:02X}", byte)),
        }
    }
}

fn is_script(kind: &str) -> bool {
    let kind = kind.trim().to_ascii_lowercase();
    kind.is_empty() || kind.ends_with("javascript") || kind == "module"
}

impl Page {
    pub fn new(source: &str, url: &str, fonts: Rc<Fonts>, width: i32, height: i32, dark: bool) -> Self {
        let doc = html::parse(source);
        let base = doc.find_tag("base").and_then(|node| doc.attr(node, "href")).and_then(|href| resolve(url, href)).unwrap_or_else(|| url.to_string());
        let (address, fragment) = match url.split_once('#') { Some((_, part)) => (url, Some(part.to_string())), None => (url, None) };
        let title = doc.title().unwrap_or_default();
        let mut js = Runtime::new(doc, address);
        js.set_fonts(fonts);
        js.set_viewport(width.max(1) as usize, height.max(1) as usize);
        js.set_dark(dark);
        js.online = true;
        let mut page = Self {
            url: url.to_string(), base, title, js, scroll: Scroll::default(), width, height, frames: Frames::new(), players: BTreeMap::new(),
            failed: BTreeMap::new(), wants: Vec::new(), jobs: BTreeMap::new(), next_job: 1, done: 0, asked: BTreeSet::new(), seen: BTreeSet::new(),
            scanned: u64::MAX, sheets: 0, scripts: Vec::new(), scripts_open: 0, scripts_ran: false, popup: None, grab: Grab::None, at: None,
            fragment, find: String::new(), matches: Vec::new(), match_at: 0, dirty: true, log: Vec::new(),
        };
        page.scan();
        page.run_ready();
        let first = (0..page.doc().nodes.len()).find(|node| page.doc().has_attr(*node, "autofocus") && page.js.node_is_editable(*node));
        if let Some(node) = first { page.js.set_pointer(Pointer { hover: None, focus: Some(node) }); }
        page
    }

    fn doc(&self) -> &Document { &self.js.document }

    fn want(&mut self, kind: Kind, url: String, job: Job) {
        let id = self.next_job;
        self.next_job += 1;
        self.jobs.insert(id, job);
        self.wants.push(Want { id, kind, url, method: String::from("GET"), body: None });
    }

    pub fn take_wants(&mut self) -> Vec<Want> { core::mem::take(&mut self.wants) }

    /// Finished and total resources.
    pub fn progress(&self) -> (u32, u32) { (self.done, self.done + self.jobs.len() as u32) }

    /// True while a missing style sheet would make the page look wrong.
    pub fn styling(&self) -> bool { self.jobs.values().any(|job| matches!(job, Job::Style(_))) }

    /// Look for style sheets, scripts and videos that are new in the document.
    fn scan(&mut self) {
        if self.scanned == self.doc().version { return; }
        self.scanned = self.doc().version;
        let mut found = Vec::new();
        for (index, node) in self.js.document.nodes.iter().enumerate() {
            if !node.is_element || !matches!(node.tag.as_str(), "link" | "script" | "video" | "style") || self.seen.contains(&index) { continue; }
            // Nodes a script made but did not insert yet.
            if index != 0 && node.parent.is_none() { continue; }
            found.push((index, node.tag.clone()));
        }
        for (node, tag) in found {
            self.seen.insert(node);
            let attr = |name: &str| self.js.document.attr(node, name).unwrap_or("").trim().to_string();
            match tag.as_str() {
                "link" => {
                    let rel = attr("rel").to_ascii_lowercase();
                    let mut words = rel.split_ascii_whitespace();
                    if !words.clone().any(|word| word == "stylesheet") || words.any(|word| word == "alternate") { continue; }
                    let media = attr("media");
                    if media.eq_ignore_ascii_case("print") && attr("onload").is_empty() { continue; }
                    let Some(url) = resolve(&self.base, &attr("href")) else { continue; };
                    self.sheet(node, url);
                }
                "style" => {
                    let text = self.js.document.text_content(node);
                    if text.contains("@import") {
                        let (text, imports) = localize(&text, &self.base);
                        self.js.document.set_text_content(node, &text);
                        for url in imports { self.sheet(node, url); }
                    }
                }
                "script" => {
                    if !is_script(&attr("type")) || self.js.document.has_attr(node, "nomodule") || self.scripts.len() >= MAX_SCRIPTS { continue; }
                    let source = attr("src");
                    if source.is_empty() {
                        let text = self.js.document.text_content(node);
                        self.scripts.push(Some(js::Script::inline(text)));
                    } else if let Some(url) = resolve(&self.base, &source) {
                        self.scripts.push(None);
                        self.scripts_open += 1;
                        let index = self.scripts.len() - 1;
                        self.want(Kind::Script, url, Job::Script(index));
                    }
                }
                _ => if self.js.document.has_attr(node, "autoplay") { self.load_video(node); },
            }
        }
    }

    fn sheet(&mut self, node: usize, url: String) {
        if self.sheets >= MAX_SHEETS { return; }
        self.sheets += 1;
        if url.starts_with("data:") {
            if let Some((_, bytes)) = data_url(&url) { self.add_sheet(node, &String::from_utf8_lossy(&bytes), &url); }
            return;
        }
        self.want(Kind::Style, url, Job::Style(node));
    }

    fn add_sheet(&mut self, node: usize, css: &str, url: &str) {
        let (css, imports) = localize(css, url);
        // An imported sheet comes before the rules of the one that names it.
        let before = self.js.document.text_content(node);
        let text = if before.is_empty() { css } else { format!("{}\n{}", css, before) };
        self.js.document.set_text_content(node, &text);
        for url in imports { self.sheet(node, url); }
        self.dirty = true;
    }

    fn video_source(&self, node: usize) -> Option<String> {
        let doc = self.doc();
        let own = doc.attr(node, "src").filter(|src| !src.trim().is_empty()).map(str::to_string);
        let source = own.or_else(|| {
            let sources: Vec<usize> = doc.elements_in(node, false).into_iter().filter(|child| doc.nodes[*child].tag == "source").collect();
            let mp4 = |child: &&usize| doc.attr(**child, "type").unwrap_or("").contains("mp4") || doc.attr(**child, "src").unwrap_or("").contains(".mp4");
            sources.iter().find(mp4).or(sources.first()).and_then(|child| doc.attr(*child, "src")).map(str::to_string)
        })?;
        resolve(&self.base, &source)
    }

    fn load_video(&mut self, node: usize) {
        if self.players.contains_key(&node) || self.jobs.values().any(|job| matches!(job, Job::Video(other) if *other == node)) { return; }
        self.failed.remove(&node);
        match self.video_source(node) {
            Some(url) => self.want(Kind::Video, url, Job::Video(node)),
            None => { self.failed.insert(node, String::from("No playable source")); }
        }
        self.dirty = true;
    }

    /// The picture of a page that is only a picture.
    pub fn supply_image(&mut self, source: &str, image: Image) {
        self.asked.insert(source.to_string());
        self.js.add_image(source, Rc::new(image));
        self.dirty = true;
    }

    /// The file of a page that is only a video.
    pub fn supply_video(&mut self, bytes: Vec<u8>) {
        if let Some(node) = self.doc().find_tag("video") { self.start_video(node, bytes); }
    }

    pub fn set_dark(&mut self, dark: bool) { self.js.set_dark(dark); self.dirty = true; }

    /// Hand a finished file to the video element that asked for it.
    fn start_video(&mut self, node: usize, bytes: Vec<u8>) {
        match Player::new(bytes) {
            Ok(mut player) => {
                player.playing = true;
                player.repeat = self.doc().has_attr(node, "loop");
                self.js.set_media(node, player.size());
                if let Some(frame) = &player.frame { self.frames.insert(node, frame.clone()); }
                self.players.insert(node, player);
            }
            Err(error) => { self.log.push(format!("video: {}", error)); self.failed.insert(node, error); }
        }
    }

    pub fn answer(&mut self, id: u32, answer: Answer) {
        let Some(job) = self.jobs.remove(&id) else { return; };
        self.done += 1;
        self.dirty = true;
        let good = (200..300).contains(&answer.status);
        match job {
            Job::Style(node) => if let (Content::Bytes(bytes), true) = (&answer.content, good) {
                self.add_sheet(node, &String::from_utf8_lossy(bytes), &answer.url);
            },
            Job::Script(index) => {
                self.scripts_open -= 1;
                let source = match (&answer.content, good) { (Content::Bytes(bytes), true) => String::from_utf8_lossy(bytes).into_owned(), _ => String::new() };
                self.scripts[index] = Some(js::Script::external(answer.url, source));
            }
            Job::Image(source) => if let (Content::Image(image), true) = (answer.content, good) { self.js.add_image(&source, Rc::new(image)); },
            Job::Request(id) => {
                let result = match answer.content {
                    Content::Bytes(bytes) => Ok(js::FetchedResource {
                        url: answer.url, body: String::from_utf8_lossy(&bytes).into_owned(), status: answer.status,
                        status_text: String::from(if good { "OK" } else { "Error" }), method: String::from("GET"), request_body: None,
                        allow_origin: answer.allow_origin, content_type: answer.media_type,
                    }),
                    Content::Failed(error) => Err(format!("TypeError: {}", error)),
                    Content::Image(_) => Err(String::from("TypeError: not text")),
                };
                let errors = self.js.finish_request(id, result);
                self.note(errors);
            }
            Job::Video(node) => match (answer.content, good) {
                (Content::Bytes(bytes), true) => self.start_video(node, bytes),
                (Content::Failed(error), _) => { self.failed.insert(node, error); }
                _ => { self.failed.insert(node, format!("The server answered {}", answer.status)); }
            },
        }
        self.run_ready();
    }

    fn note(&mut self, errors: Vec<js::JsError>) {
        let _ = errors;
        let mut lines = self.js.take_logs();
        self.log.append(&mut lines);
        self.scan();
        for request in self.js.take_requests() {
            let id = self.next_job;
            self.next_job += 1;
            self.jobs.insert(id, Job::Request(request.id));
            self.wants.push(Want { id, kind: Kind::Request, url: request.url, method: request.method, body: request.body });
        }
        if let Some(title) = self.doc().title() { self.title = title; }
    }

    /// Run the scripts once all of them are here, in document order.
    fn run_ready(&mut self) {
        while self.scripts_open == 0 && self.scripts.iter().any(Option::is_some) {
            let ready: Vec<js::Script> = self.scripts.iter_mut().filter_map(Option::take).filter(|script| !script.source.trim().is_empty()).collect();
            if ready.is_empty() { break; }
            let errors = if self.scripts_ran { ready.iter().flat_map(|script| self.js.run_scripts(core::slice::from_ref(script))).collect() } else { self.js.run_scripts(&ready) };
            self.scripts_ran = true;
            self.note(errors);
            self.dirty = true;
        }
    }

    /// Let time pass. True when the page has to be painted again.
    pub fn tick(&mut self, elapsed: u64) -> bool {
        if self.js.busy() {
            let before = self.doc().version;
            let errors = self.js.advance_time(elapsed);
            if self.doc().version != before { self.dirty = true; }
            self.note(errors);
        }
        let mut ended = Vec::new();
        for (node, player) in &mut self.players {
            if player.advance(elapsed) {
                if let Some(frame) = &player.frame { self.frames.insert(*node, frame.clone()); }
                self.dirty = true;
                if !player.playing { ended.push(*node); }
            }
        }
        for node in ended { let errors = self.js.dispatch_event(node, "ended", None); self.note(errors); }
        self.dirty
    }

    /// True while a video runs or scripts wait for a time.
    pub fn lively(&self) -> bool { self.js.busy() || self.players.values().any(|player| player.playing) }

    pub fn dirty(&self) -> bool { self.dirty }

    pub fn resize(&mut self, width: i32, height: i32) {
        if (width, height) == (self.width, self.height) || width < 1 || height < 1 { return; }
        // Keep the same part of the page in view.
        let old = self.js.layout().height.max(1) as i64;
        let part = self.scroll.y as i64;
        self.width = width;
        self.height = height;
        self.popup = None;
        self.js.set_viewport(width as usize, height as usize);
        let new = self.js.layout().height as i64;
        self.scroll.y = (part * new / old) as i32;
        self.clamp();
        self.search();
        self.dirty = true;
    }

    fn view(&mut self) -> Rc<Layout> {
        let fresh = !self.js.settled();
        let layout = self.js.layout();
        if fresh {
            self.pictures(&layout);
            self.clamp_to(&layout);
            if !self.styling() {
                if let Some(id) = self.fragment.take() { self.jump(&id); }
            }
        }
        layout
    }

    /// Ask for the pictures the layout could not find.
    fn pictures(&mut self, layout: &Layout) {
        let mut inline = Vec::new();
        for source in &layout.wanted {
            if self.asked.len() >= MAX_IMAGES * 2 || self.asked.contains(source) { continue; }
            self.asked.insert(source.clone());
            if let Some((_, bytes)) = data_url(source) {
                if let Some(image) = decode_picture(&bytes) { inline.push((source.clone(), image)); }
            } else if self.asked.len() <= MAX_IMAGES {
                if let Some(url) = resolve(&self.base, source) { self.want(Kind::Image, url, Job::Image(source.clone())); }
            }
        }
        for (source, image) in inline { self.js.add_image(&source, Rc::new(image)); self.dirty = true; }
    }

    fn clamp_to(&mut self, layout: &Layout) {
        self.scroll.y = self.scroll.y.min(layout.height - self.height).max(0);
        self.scroll.x = self.scroll.x.min(layout.width - self.width).max(0);
    }

    fn clamp(&mut self) { let layout = self.js.layout(); self.clamp_to(&layout); }

    pub fn paint(&mut self, painter: &mut Painter, canvas: &mut Canvas) {
        self.scan();
        let mut layout = self.view();
        // Pictures inside the page itself are there at once.
        if !self.js.settled() { layout = self.view(); }
        self.dirty = false;
        if let Some(y) = self.js.scroll_request() { self.scroll.y = y; self.clamp_to(&layout); }
        self.js.set_scroll(self.scroll.y);
        painter.paint(&layout, &self.js.images, &self.frames, &self.scroll, canvas);
        let doc = &self.js.document;
        for draw in &layout.draws {
            let Command::Video(node) = draw.what else { continue; };
            let (dx, dy) = paint::shift(&layout, &self.scroll, draw.anchor);
            let area = (draw.area.0 / PX + dx, draw.area.1 / PX + dy, draw.area.2 / PX, draw.area.3 / PX);
            let state = match self.players.get(&node) {
                Some(player) => overlay::Video::Loaded { playing: player.playing, position: player.position(), duration: player.duration },
                None if self.jobs.values().any(|job| matches!(job, Job::Video(other) if *other == node)) => overlay::Video::Loading,
                None => match self.failed.get(&node) { Some(error) => overlay::Video::Failed(error), None => overlay::Video::Waiting },
            };
            let over = self.at.is_some_and(|(x, y)| x >= area.0 && x < area.0 + area.2 && y >= area.1 && y < area.1 + area.3);
            overlay::video(canvas, painter, area, &state, over, doc.has_attr(node, "controls"));
        }
        for (index, (x, y, w, h)) in self.matches.iter().enumerate() {
            overlay::mark(canvas, (*x - self.scroll.x, *y - self.scroll.y, *w, *h), index == self.match_at);
        }
        if let Some(popup) = &self.popup {
            overlay::list(canvas, painter, popup.area, popup.options.iter().skip(popup.first).map(|(_, text)| text.as_str()), popup.at - popup.first.min(popup.at));
        }
        overlay::scroll_bar(canvas, self.scroll.y, layout.height, matches!(self.grab, Grab::Bar(_)) || self.at.is_some_and(|(x, _)| x >= self.width - BAR));
    }

    // -- Pointer -----------------------------------------------------------

    fn hit(&mut self, x: i32, y: i32) -> Option<usize> {
        let layout = self.js.layout();
        paint::hit(&layout, &self.scroll, x, y)
    }

    fn up(&self, node: usize, tags: &[&str]) -> Option<usize> {
        let mut at = Some(node);
        for _ in 0..512 {
            let index = at?;
            let entry = self.doc().nodes.get(index)?;
            if entry.is_element && tags.contains(&entry.tag.as_str()) { return Some(index); }
            at = entry.parent;
        }
        None
    }

    /// Address of the link around a node.
    fn link(&self, node: usize) -> Option<(usize, String)> {
        let link = self.up(node, &["a", "area"])?;
        let href = self.doc().attr(link, "href")?.trim();
        (!href.is_empty()).then(|| (link, href.to_string()))
    }

    /// Follow the pointer. Returns whether to paint, and the link under it.
    pub fn hover(&mut self, x: i32, y: i32) -> (bool, Option<String>) {
        let was = self.at;
        self.at = (x >= 0 && y >= 0 && x < self.width && y < self.height).then_some((x, y));
        let node = if self.at.is_some() { self.hit(x, y) } else { None };
        let bar = |at: Option<(i32, i32)>| at.is_some_and(|(x, _)| x >= self.width - BAR);
        let mut changed = bar(was) != bar(self.at);
        if let Some(popup) = &mut self.popup {
            if let Some(row) = overlay::row(popup.area, x, y) {
                let at = (popup.first + row).min(popup.options.len().saturating_sub(1));
                changed |= at != popup.at;
                popup.at = at;
            }
        }
        let pointer = self.js.pointer();
        let video = |page: &Self, node: Option<usize>| node.is_some_and(|node| page.doc().nodes[node].tag == "video");
        changed |= pointer.hover != node && (video(self, pointer.hover) || video(self, node));
        changed |= self.js.set_pointer(Pointer { hover: node, ..pointer });
        if changed { self.dirty = true; }
        let link = node.and_then(|node| self.link(node)).and_then(|(_, href)| if href.starts_with('#') { Some(href) } else { resolve(&self.base, &href) });
        (changed, link)
    }

    fn video_area(&mut self, node: usize) -> Option<(i32, i32, i32, i32)> {
        let layout = self.js.layout();
        let draw = layout.draws.iter().find(|draw| matches!(draw.what, Command::Video(other) if other == node))?;
        let (dx, dy) = paint::shift(&layout, &self.scroll, draw.anchor);
        Some((draw.area.0 / PX + dx, draw.area.1 / PX + dy, draw.area.2 / PX, draw.area.3 / PX))
    }

    fn set_focus(&mut self, node: Option<usize>) {
        let pointer = self.js.pointer();
        if pointer.focus == node { return; }
        if let Some(old) = pointer.focus { let errors = self.js.dispatch_event(old, "blur", None); self.note(errors); }
        self.js.set_pointer(Pointer { focus: node, ..pointer });
        if let Some(new) = node { let errors = self.js.dispatch_event(new, "focus", None); self.note(errors); }
        self.dirty = true;
    }

    pub fn press(&mut self, x: i32, y: i32) -> Option<Go> {
        if let Some(popup) = self.popup.take() {
            self.dirty = true;
            if let Some(row) = overlay::row(popup.area, x, y) { self.choose(popup.node, popup.options.get(popup.first + row).map(|option| option.0)); }
            return None;
        }
        let height = self.js.layout().height;
        if x >= self.width - BAR && height > self.height {
            let (top, length) = overlay::thumb(self.height, self.scroll.y, height);
            if y < top || y >= top + length { self.scroll_bar_to(y - length / 2); self.grab = Grab::Bar(length / 2); } else { self.grab = Grab::Bar(y - top); }
            self.dirty = true;
            return None;
        }
        let node = self.hit(x, y)?;
        if let Some(video) = self.up(node, &["video"]) {
            let area = self.video_area(video)?;
            if self.players.contains_key(&video) && overlay::on_track(area, x, y) { self.grab = Grab::Video(video); self.seek_to(video, x); return None; }
            match self.players.get_mut(&video) { Some(player) => player.toggle(), None => self.load_video(video) }
            self.dirty = true;
            let errors = self.js.dispatch_click(video);
            self.note(errors);
            return self.follow();
        }
        let focus = self.up(node, &["input", "textarea", "select", "button", "a"]).filter(|node| !self.doc().has_attr(*node, "disabled"));
        self.set_focus(focus);
        if let Some(control) = focus {
            let kind = self.input_type(control);
            if self.doc().nodes[control].tag == "select" { self.open_list(control); return None; }
            if kind == "range" { self.grab = Grab::Range(control); self.slide(control, x); return None; }
        }
        self.click(node)
    }

    fn input_type(&self, node: usize) -> String {
        if self.doc().nodes[node].tag != "input" { return String::new(); }
        self.doc().attr(node, "type").unwrap_or("text").trim().to_ascii_lowercase()
    }

    /// Everything a click means besides moving the focus.
    fn click(&mut self, node: usize) -> Option<Go> {
        let mut node = node;
        // A label stands for its control.
        if self.up(node, &["input", "button", "a", "select", "textarea"]).is_none() {
            if let Some(label) = self.up(node, &["label"]) {
                let target = match self.doc().attr(label, "for") {
                    Some(id) => self.doc().nodes.iter().enumerate().position(|(index, _)| self.doc().attr(index, "id") == Some(id)),
                    None => self.doc().elements_in(label, false).into_iter().find(|child| matches!(self.doc().nodes[*child].tag.as_str(), "input" | "select" | "textarea")),
                };
                if let Some(target) = target {
                    node = target;
                    if self.js.node_is_editable(target) { self.set_focus(Some(target)); }
                }
            }
        }
        let radio = self.up(node, &["input"]).filter(|node| self.input_type(*node) == "radio");
        let submit = self.up(node, &["button", "input"]).filter(|node| self.submits(*node));
        let errors = self.js.dispatch_click(node);
        let prevented = self.js.event_prevented();
        self.note(errors);
        self.dirty = true;
        if let Some(radio) = radio { self.pick(radio); }
        if let Some(go) = self.follow() { return Some(go); }
        if prevented { return None; }
        if let Some(summary) = self.up(node, &["summary"]) {
            if let Some(details) = self.up(summary, &["details"]) {
                if self.doc().has_attr(details, "open") { self.js.document.remove_attr(details, "open"); } else { self.js.document.set_attr(details, "open", ""); }
            }
        }
        if let Some(button) = submit { return self.submit(button); }
        let (link, href) = self.link(node)?;
        if let Some(id) = href.strip_prefix('#') { self.jump(id); return None; }
        let target = self.doc().attr(link, "target").unwrap_or("").to_string();
        self.go(&href, target.eq_ignore_ascii_case("_blank"))
    }

    fn go(&mut self, href: &str, new_tab: bool) -> Option<Go> {
        let fragment = href.split_once('#').map(|(_, id)| id.to_string());
        let url = resolve(&self.base, href)?;
        let here = self.url.split('#').next().unwrap_or("");
        if let (Some(id), true) = (&fragment, url == here) { self.jump(id); return None; }
        Some(Go { url: match fragment { Some(id) if !url.contains('#') => format!("{}#{}", url, id), _ => url }, post: None, new_tab })
    }

    /// Where a script sent the page.
    pub fn follow(&mut self) -> Option<Go> {
        let target = self.js.take_navigation()?;
        self.go(&target, false)
    }

    /// The link at a point, for opening it in another tab.
    pub fn link_at(&mut self, x: i32, y: i32) -> Option<Go> {
        let node = self.hit(x, y)?;
        let (_, href) = self.link(node)?;
        self.go(&href, true)
    }

    pub fn drag(&mut self, x: i32, y: i32) -> bool {
        match self.grab {
            Grab::None => return false,
            Grab::Bar(offset) => self.scroll_bar_to(y - offset),
            Grab::Video(node) => self.seek_to(node, x),
            Grab::Range(node) => self.slide(node, x),
        }
        true
    }

    pub fn release(&mut self) {
        if let Grab::Range(node) = self.grab { let value = self.doc().attr(node, "value").unwrap_or("").to_string(); let errors = self.js.dispatch_event(node, "change", Some(&value)); self.note(errors); }
        if self.grab != Grab::None { self.dirty = true; }
        self.grab = Grab::None;
    }

    fn scroll_bar_to(&mut self, top: i32) {
        let height = self.js.layout().height;
        let (_, length) = overlay::thumb(self.height, 0, height);
        let room = (self.height - length).max(1) as i64;
        self.scroll.y = (top as i64 * (height - self.height) as i64 / room) as i32;
        self.clamp();
        self.dirty = true;
    }

    fn seek_to(&mut self, node: usize, x: i32) {
        let Some(area) = self.video_area(node) else { return; };
        if let Some(player) = self.players.get_mut(&node) {
            player.seek(overlay::track_share(area, x) as u64 * player.duration / 1000);
            if let Some(frame) = &player.frame { self.frames.insert(node, frame.clone()); }
        }
        self.dirty = true;
    }

    fn slide(&mut self, node: usize, x: i32) {
        let Some((left, _, width, _)) = self.js.layout().node_rect(node) else { return; };
        let number = |name: &str, default: i32| self.doc().attr(node, name).and_then(|value| value.trim().parse().ok()).unwrap_or(default);
        let (min, max, step) = (number("min", 0), number("max", 100), number("step", 1).max(1));
        let share = (x + self.scroll.x - left - 7).clamp(0, (width - 14).max(1));
        let value = min + ((max - min) as i64 * share as i64 / (width - 14).max(1) as i64) as i32;
        let text = (min + (value - min + step / 2) / step * step).min(max).to_string();
        self.js.document.set_attr(node, "value", &text);
        let errors = self.js.dispatch_event(node, "input", Some(&text));
        self.note(errors);
        self.dirty = true;
    }

    /// Scroll by a distance, first inside the box under the pointer.
    pub fn wheel(&mut self, x: i32, y: i32, distance: i32) -> bool {
        self.popup = None;
        let layout = self.js.layout();
        if let Some((node, left, top)) = paint::scroller(&layout, &self.scroll, x, y, 0, distance) {
            self.scroll.inner.insert(node, (left, top));
            self.dirty = true;
            return true;
        }
        self.scroll_by(distance)
    }

    fn scroll_by(&mut self, distance: i32) -> bool {
        let before = self.scroll.y;
        self.scroll.y = self.scroll.y.saturating_add(distance).max(0);
        self.clamp();
        if self.scroll.y == before { return false; }
        self.js.set_scroll(self.scroll.y);
        let root = self.doc().root;
        let errors = self.js.dispatch_event(root, "scroll", None);
        self.note(errors);
        self.dirty = true;
        true
    }

    /// Scroll to an element by its id or name.
    fn jump(&mut self, id: &str) {
        if id.is_empty() || id == "top" { self.scroll.y = 0; self.dirty = true; return; }
        let doc = self.doc();
        let node = (0..doc.nodes.len()).find(|node| doc.attr(*node, "id") == Some(id) || (doc.nodes[*node].tag == "a" && doc.attr(*node, "name") == Some(id)));
        if let Some((_, y, _, _)) = node.and_then(|node| self.js.layout().node_rect(node)) { self.scroll.y = y; self.clamp(); self.dirty = true; }
    }

    // -- Forms -------------------------------------------------------------

    fn submits(&self, node: usize) -> bool {
        match self.doc().nodes[node].tag.as_str() {
            "button" => !matches!(self.doc().attr(node, "type").unwrap_or("submit").trim().to_ascii_lowercase().as_str(), "button" | "reset"),
            _ => matches!(self.input_type(node).as_str(), "submit" | "image"),
        }
    }

    /// Choose one radio button of its group.
    fn pick(&mut self, node: usize) {
        let name = self.doc().attr(node, "name").unwrap_or("").to_string();
        let form = self.up(node, &["form"]);
        let others: Vec<usize> = (0..self.doc().nodes.len()).filter(|other| *other != node && self.doc().nodes[*other].tag == "input"
            && self.doc().has_attr(*other, "checked") && self.input_type(*other) == "radio" && self.doc().attr(*other, "name") == Some(&name)
            && self.up(*other, &["form"]) == form).collect();
        for other in others { self.js.document.remove_attr(other, "checked"); }
        self.js.document.set_attr(node, "checked", "");
    }

    fn options(&self, select: usize) -> Vec<(usize, String)> {
        let doc = self.doc();
        doc.elements_in(select, false).into_iter().filter(|node| doc.nodes[*node].tag == "option" && !doc.has_attr(*node, "disabled"))
            .map(|node| (node, doc.attr(node, "label").map(str::to_string).unwrap_or_else(|| doc.text_content(node)).split_whitespace().collect::<Vec<_>>().join(" "))).collect()
    }

    fn open_list(&mut self, node: usize) {
        let options = self.options(node);
        if options.is_empty() { return; }
        let Some((x, y, w, h)) = self.js.layout().node_rect(node) else { return; };
        let at = options.iter().position(|(option, _)| self.doc().has_attr(*option, "selected")).unwrap_or(0);
        let rows = (options.len() as i32).min((self.height / overlay::ROW - 1).max(1)).min(14);
        let widest = options.iter().map(|(_, text)| text.chars().count() as i32).max().unwrap_or(0) * 8 + 28;
        let height = rows * overlay::ROW + 8;
        let (left, top) = (x - self.scroll.x, y - self.scroll.y);
        let top = if top + h + height <= self.height { top + h + 2 } else { (top - height - 2).max(0) };
        let width = w.max(widest).min(self.width);
        self.popup = Some(Popup { node, area: (left.min(self.width - width).max(0), top, width, height), first: (at as i32 - rows + 1).max(0) as usize, at, options });
        self.dirty = true;
    }

    fn choose(&mut self, select: usize, option: Option<usize>) {
        let Some(option) = option else { return; };
        for (other, _) in self.options(select) { if other != option { self.js.document.remove_attr(other, "selected"); } }
        self.js.document.set_attr(option, "selected", "");
        let value = self.option_value(option);
        self.js.document.set_attr(select, "value", &value);
        for event in ["input", "change"] { let errors = self.js.dispatch_event(select, event, Some(&value)); self.note(errors); }
        self.dirty = true;
    }

    fn option_value(&self, option: usize) -> String {
        self.doc().attr(option, "value").map(str::to_string).unwrap_or_else(|| self.doc().text_content(option).trim().to_string())
    }

    /// Send the form around a control.
    fn submit(&mut self, from: usize) -> Option<Go> {
        let form = self.up(from, &["form"])?;
        let doc = self.doc();
        let mut query = String::new();
        let mut add = |name: &str, value: &str| {
            if !query.is_empty() { query.push('&'); }
            encode(name, &mut query);
            query.push('=');
            encode(value, &mut query);
        };
        for node in doc.elements_in(form, false) {
            let Some(name) = doc.attr(node, "name").filter(|name| !name.is_empty()) else { continue; };
            if doc.has_attr(node, "disabled") { continue; }
            match doc.nodes[node].tag.as_str() {
                "input" => match self.input_type(node).as_str() {
                    "checkbox" | "radio" => if doc.has_attr(node, "checked") { add(name, doc.attr(node, "value").unwrap_or("on")); },
                    "submit" | "image" | "button" | "reset" => if node == from { add(name, doc.attr(node, "value").unwrap_or("")); },
                    "file" => {}
                    _ => add(name, doc.attr(node, "value").unwrap_or("")),
                },
                "button" => if node == from { add(name, doc.attr(node, "value").unwrap_or("")); },
                "textarea" => add(name, &doc.text_content(node)),
                "select" => {
                    let options = self.options(node);
                    let chosen = options.iter().find(|(option, _)| doc.has_attr(*option, "selected")).or(options.first());
                    if let Some((option, _)) = chosen { add(name, &self.option_value(*option)); }
                }
                _ => {}
            }
        }
        let action = doc.attr(from, "formaction").or_else(|| doc.attr(form, "action")).unwrap_or("").to_string();
        let post = doc.attr(form, "method").unwrap_or("").eq_ignore_ascii_case("post");
        let url = if action.trim().is_empty() { self.url.split('#').next()?.to_string() } else { resolve(&self.base, &action)? };
        if post { return Some(Go { url, post: Some(query), new_tab: false }); }
        let plain = url.split('?').next().unwrap_or(&url);
        Some(Go { url: format!("{}?{}", plain, query), post: None, new_tab: false })
    }

    // -- Keyboard ----------------------------------------------------------

    /// True while keys go into a field of the page.
    pub fn editing(&self) -> bool {
        self.js.pointer().focus.is_some_and(|node| self.js.node_is_editable(node) && !matches!(self.input_type(node).as_str(),
            "checkbox" | "radio" | "button" | "submit" | "reset" | "file" | "image" | "range" | "color"))
    }

    pub fn key(&mut self, key: Key) -> Option<Go> {
        if self.popup.is_some() { return self.list_key(key); }
        let focus = self.js.pointer().focus;
        if self.editing() {
            let node = focus?;
            let area = self.doc().nodes[node].tag == "textarea";
            match key {
                Key::Char(byte) => { let errors = self.js.press_key(node, byte, false); self.note(errors); }
                Key::Backspace => { let errors = self.js.press_key(node, 8, false); self.note(errors); }
                Key::Enter if area => {
                    let text = self.doc().text_content(node) + "\n";
                    self.js.document.set_text_content(node, &text);
                    let errors = self.js.dispatch_event(node, "input", Some(&text));
                    self.note(errors);
                }
                Key::Enter => {
                    let errors = self.js.press_key(node, 13, false);
                    let prevented = self.js.event_prevented();
                    self.note(errors);
                    self.dirty = true;
                    if let Some(go) = self.follow() { return Some(go); }
                    if prevented { return None; }
                    // The first submit button counts as pressed.
                    let button = self.up(node, &["form"]).and_then(|form| self.doc().elements_in(form, false).into_iter()
                        .find(|child| matches!(self.doc().nodes[*child].tag.as_str(), "button" | "input") && self.submits(*child)));
                    return match button { Some(button) => self.submit(button), None => self.submit(node) };
                }
                Key::Escape => self.set_focus(None),
                Key::Tab => self.next_focus(),
                Key::PageUp | Key::PageDown => { self.scroll_by(if key == Key::PageDown { self.height - LINE } else { LINE - self.height }); }
                _ => return None,
            }
            self.dirty = true;
            return self.follow();
        }
        let page = self.height - LINE;
        match key {
            Key::Up => { self.scroll_by(-LINE); }
            Key::Down => { self.scroll_by(LINE); }
            Key::PageUp => { self.scroll_by(-page); }
            Key::PageDown => { self.scroll_by(page); }
            Key::Home => { self.scroll_by(i32::MIN / 2); }
            Key::End => { self.scroll_by(i32::MAX / 2); }
            Key::Tab => self.next_focus(),
            Key::Escape => self.set_focus(None),
            Key::Enter => return focus.and_then(|node| self.click(node)),
            Key::Char(b' ') => {
                if let Some(player) = self.players.values_mut().next() { player.toggle(); self.dirty = true; return None; }
                if let Some(node) = focus.filter(|node| matches!(self.doc().nodes[*node].tag.as_str(), "input" | "button")) { return self.click(node); }
                self.scroll_by(page);
            }
            Key::Left | Key::Right => for player in self.players.values_mut().take(1) {
                let time = player.position();
                player.seek(if key == Key::Right { time + 5000 } else { time.saturating_sub(5000) });
                self.dirty = true;
            },
            _ => {}
        }
        None
    }

    fn list_key(&mut self, key: Key) -> Option<Go> {
        let popup = self.popup.as_mut()?;
        let rows = ((popup.area.3 - 8) / overlay::ROW) as usize;
        match key {
            Key::Up => popup.at = popup.at.saturating_sub(1),
            Key::Down => popup.at = (popup.at + 1).min(popup.options.len() - 1),
            Key::Enter => { let (node, option) = (popup.node, popup.options[popup.at].0); self.popup = None; self.choose(node, Some(option)); return None; }
            _ => { self.popup = None; self.dirty = true; return None; }
        }
        popup.first = popup.first.clamp((popup.at + 1).saturating_sub(rows), popup.at);
        self.dirty = true;
        None
    }

    fn next_focus(&mut self) {
        let doc = self.doc();
        let order: Vec<usize> = doc.elements_in(doc.root, false).into_iter().filter(|node| {
            let tag = doc.nodes[*node].tag.as_str();
            !doc.has_attr(*node, "disabled") && (matches!(tag, "button" | "select" | "textarea") || (tag == "input" && self.input_type(*node) != "hidden") || (tag == "a" && doc.has_attr(*node, "href")))
        }).collect();
        if order.is_empty() { return; }
        let at = self.js.pointer().focus.and_then(|node| order.iter().position(|other| *other == node)).map_or(0, |at| (at + 1) % order.len());
        // Hidden elements have no place on the page.
        for step in 0..order.len() {
            let node = order[(at + step) % order.len()];
            let Some((_, y, _, h)) = self.js.layout().node_rect(node) else { continue; };
            self.set_focus(Some(node));
            if y < self.scroll.y || y + h > self.scroll.y + self.height { self.scroll.y = y - self.height / 3; self.clamp(); }
            return;
        }
    }

    // -- Find --------------------------------------------------------------

    /// Mark a text on the page. Returns the current and the number of matches.
    pub fn look_for(&mut self, text: &str) -> (usize, usize) {
        self.find = text.to_string();
        self.search();
        // Start with the first one from here on.
        self.match_at = self.matches.iter().position(|area| area.1 >= self.scroll.y).unwrap_or(0);
        self.show_match();
        self.found()
    }

    pub fn found(&self) -> (usize, usize) { (if self.matches.is_empty() { 0 } else { self.match_at + 1 }, self.matches.len()) }

    pub fn next_match(&mut self, back: bool) -> (usize, usize) {
        let count = self.matches.len();
        if count > 0 { self.match_at = (self.match_at + if back { count - 1 } else { 1 }) % count; self.show_match(); }
        self.found()
    }

    fn show_match(&mut self) {
        self.dirty = true;
        let Some(area) = self.matches.get(self.match_at).copied() else { return; };
        if area.1 < self.scroll.y + 40 || area.1 + area.3 > self.scroll.y + self.height - 40 { self.scroll.y = area.1 - self.height / 3; self.clamp(); }
    }

    fn search(&mut self) {
        self.matches.clear();
        self.match_at = 0;
        let query = self.find.to_ascii_lowercase();
        if query.is_empty() { return; }
        let layout = self.js.layout();
        let fonts = self.js.fonts();
        for draw in &layout.draws {
            let Command::Text { text, font, .. } = &draw.what else { continue; };
            // ASCII folding keeps the byte positions.
            let (up, down) = fonts.extent(font);
            let folded = text.to_ascii_lowercase();
            let mut from = 0;
            while let Some(at) = folded[from..].find(&query) {
                let start = from + at;
                let x = draw.area.0 + fonts.width(font, &text[..start]);
                let w = fonts.width(font, &text[start..start + query.len()]);
                self.matches.push((x / PX, (draw.area.1 - up) / PX, (w + PX - 1) / PX, (up + down) / PX));
                from = start + query.len();
                if self.matches.len() >= 2000 { return; }
            }
        }
    }

    /// Text of the page, for a status line or a test.
    pub fn text(&self) -> String { super::text::html_to_text(&self.doc().inner_html(self.doc().root)) }
}
