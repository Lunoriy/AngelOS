//! Layout for web pages: boxes, block flow, floats and positioning.
//!
//! `Layout::new` turns a styled document into a display list. The steps are:
//! build a box tree, lay it out (block flow here, lines in `inline.rs`, flex in
//! `flex.rs`, grid and tables in `grid.rs`), place positioned boxes, and write
//! the drawing commands in stacking order (`display.rs`). All lengths are
//! 1/64 pixel. The position of a box is relative to the border box of its
//! nearest ancestor that is not an inline box.

use super::css::{Align, Cascade, Clear, Content, Display, Float, Length, ListStyle, Media, Pointer, Position, Size, Style, Styles, TextAlign, WhiteSpace};
use super::face::{Fonts, PX};
use super::html::Document;
use super::image::Image;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

#[path = "layout/display.rs"]
mod display;
#[path = "layout/flex.rs"]
mod flex;
#[path = "layout/grid.rs"]
mod grid;
#[path = "layout/inline.rs"]
mod inline;

pub use display::{Anchor, Clip, Command, Draw, Hit};

/// Pictures of a page by address, as written in the document.
pub type Images = BTreeMap<String, Rc<Image>>;

/// Inline SVG by node, size and text colour.
pub type Pictures = BTreeMap<(usize, i32, i32, u32), Rc<Image>>;

/// Everything a layout depends on.
pub struct Input<'a> {
    pub doc: &'a Document,
    pub cascade: &'a Cascade,
    pub fonts: &'a Fonts,
    pub images: &'a Images,
    /// Natural size of `<video>` elements, by node.
    pub media: &'a BTreeMap<usize, (i32, i32)>,
    pub pointer: Pointer,
    /// Drawn SVG elements, kept until the document changes.
    pub pictures: &'a RefCell<Pictures>,
}

/// A finished page.
pub struct Layout {
    /// Size of the whole page in pixels.
    pub width: i32,
    pub height: i32,
    pub draws: Vec<Draw>,
    pub clips: Vec<Clip>,
    pub anchors: Vec<Anchor>,
    pub hits: Vec<Hit>,
    /// Colour behind everything.
    pub canvas: u32,
    /// Addresses of pictures the page shows but `Images` does not have.
    pub wanted: BTreeSet<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Control { Text, Area, Select, Check, Radio, Range, Progress, Color }

#[derive(Clone, PartialEq, Debug)]
enum Kind {
    Block, Inline, Text, Break, Flex, Grid, Table, RowGroup, Row, Cell,
    Image(String), Svg, Video, Control(Control),
}

impl Kind {
    fn replaced(&self) -> bool { matches!(self, Kind::Image(_) | Kind::Svg | Kind::Video | Kind::Control(Control::Check | Control::Radio | Control::Range | Control::Progress | Control::Color)) }
}

/// Positive and negative margins that touch; the result is their sum.
#[derive(Clone, Copy, Default, Debug)]
struct Margin { up: i32, down: i32 }

impl Margin {
    fn add(self, value: i32) -> Self { Self { up: self.up.max(value), down: self.down.min(value) } }
    fn join(self, other: Margin) -> Self { Self { up: self.up.max(other.up), down: self.down.min(other.down) } }
    fn value(self) -> i32 { self.up + self.down }
}

/// Arguments of a layout, to skip one that would give the same result.
type Key = (i32, Option<i32>, Option<i32>, Option<i32>);

struct Bx {
    node: Option<usize>,
    style: Rc<Style>,
    kind: Kind,
    kids: Vec<usize>,
    parent: usize,
    text: String,
    marker: Option<String>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    /// Where an absolute box would be without its offsets.
    stay: (i32, i32),
    /// Used margins: top, right, bottom, left.
    margin: [i32; 4],
    /// Margin that sticks out below the box and collapses with the next one.
    below: Margin,
    /// Baseline of the first and of the last line, from the border top.
    baseline: Option<(i32, i32)>,
    lines: Vec<inline::Line>,
    line_text: String,
    prefer: Option<(i32, i32)>,
    last: Option<Key>,
    measured: Vec<(Key, i32)>,
    /// Bottom and right edge of the content, for scrolling boxes.
    extent: (i32, i32),
}

/// Boxes beside which text flows, in coordinates of the formatting context.
#[derive(Default)]
struct Floats { list: Vec<FloatBox> }

struct FloatBox { left: bool, x0: i32, x1: i32, y0: i32, y1: i32 }

impl Floats {
    /// Free range between the floats over `[y, y + h)`.
    fn band(&self, y: i32, h: i32, x0: i32, x1: i32) -> (i32, i32) {
        let (mut left, mut right) = (x0, x1);
        for item in self.list.iter().filter(|item| item.y0 < y + h.max(1) && item.y1 > y) {
            if item.left { left = left.max(item.x1); } else { right = right.min(item.x0); }
        }
        (left, right)
    }
    /// The next float edge below `y`.
    fn next_edge(&self, y: i32) -> Option<i32> { self.list.iter().map(|item| item.y1).filter(|edge| *edge > y).min() }
    fn clear(&self, clear: Clear) -> i32 {
        self.list.iter().filter(|item| match clear { Clear::None => false, Clear::Left => item.left, Clear::Right => !item.left, Clear::Both => true })
            .map(|item| item.y1).max().unwrap_or(i32::MIN)
    }
    fn bottom(&self) -> i32 { self.list.iter().map(|item| item.y1).max().unwrap_or(0) }
}

struct Engine<'a> {
    input: &'a Input<'a>,
    styles: Styles,
    b: Vec<Bx>,
    media: Media,
    wanted: BTreeSet<String>,
}

/// Boxes nested deeper than this are dropped, so a page cannot use up the stack.
const MAX_DEPTH: usize = 160;

impl Layout {
    pub fn new(input: &Input) -> Self {
        let media = input.cascade.media;
        let styles = input.cascade.styles(input.doc, input.pointer);
        let root_style = Rc::new(Style { display: Display::Block, ..Style::initial() });
        let mut engine = Engine { input, styles, b: Vec::new(), media, wanted: BTreeSet::new() };
        let root = engine.push(None, root_style, Kind::Block, 0);
        let kids = engine.build_kids(input.doc.root, root, 0);
        engine.adopt(root, kids);
        let (width, height) = (media.width * PX, media.height * PX);
        let mut floats = Floats::default();
        engine.layout(root, width, Some(height), Some(width), None, &mut floats, 0, 0);
        engine.b[root].h = engine.b[root].h.max(height);
        engine.settle(root);
        engine.paint(root)
    }

    /// Rectangle around everything `node` drew, in page pixels.
    pub fn node_rect(&self, node: usize) -> Option<(i32, i32, i32, i32)> {
        let mut out: Option<(i32, i32, i32, i32)> = None;
        for hit in self.hits.iter().filter(|hit| hit.node == node) {
            let (x, y, w, h) = hit.rect;
            out = Some(match out {
                None => (x, y, x + w, y + h),
                Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)),
            });
        }
        out.map(|(x0, y0, x1, y1)| (x0 / PX, y0 / PX, (x1 - x0 + PX / 2) / PX, (y1 - y0 + PX / 2) / PX))
    }
}

impl Engine<'_> {
    fn push(&mut self, node: Option<usize>, style: Rc<Style>, kind: Kind, parent: usize) -> usize {
        self.b.push(Bx {
            node, style, kind, kids: Vec::new(), parent, text: String::new(), marker: None, x: 0, y: 0, w: 0, h: 0, stay: (0, 0),
            margin: [0; 4], below: Margin::default(), baseline: None, lines: Vec::new(), line_text: String::new(), prefer: None,
            last: None, measured: Vec::new(), extent: (0, 0),
        });
        self.b.len() - 1
    }

    // -- Box tree ----------------------------------------------------------

    fn build_kids(&mut self, node: usize, parent: usize, depth: usize) -> Vec<usize> {
        let mut kids = Vec::new();
        if depth > MAX_DEPTH { return kids; }
        if let Some(style) = self.styles.before.get(&node).cloned() { self.build_pseudo(node, style, parent, &mut kids); }
        let doc = self.input.doc;
        for child in &doc.nodes[node].children { self.build(*child, parent, depth + 1, &mut kids); }
        if let Some(style) = self.styles.after.get(&node).cloned() { self.build_pseudo(node, style, parent, &mut kids); }
        kids
    }

    fn build_pseudo(&mut self, node: usize, style: Rc<Style>, parent: usize, out: &mut Vec<usize>) {
        let kind = kind_of(style.display);
        let Some(content) = style.content.clone() else { return; };
        let id = self.push(Some(node), style, kind, parent);
        let mut text = String::new();
        let mut kids = Vec::new();
        for part in content.iter() {
            match part {
                Content::Text(part) => text.push_str(part),
                Content::Attr(name) => text.push_str(self.input.doc.attr(node, name).unwrap_or("")),
                Content::Counter(_) => text.push_str(&self.ordinal(node).to_string()),
                Content::Url(url) => { let style = self.derived(id, Display::Inline); kids.push(self.push(None, style, Kind::Image(url.clone()), id)); }
            }
        }
        if !text.is_empty() { let kid = self.text_box(id, None, &text); kids.insert(0, kid); }
        self.adopt(id, kids);
        out.push(id);
    }

    /// An anonymous style: what `parent` hands down, with this `display`.
    fn derived(&self, parent: usize, display: Display) -> Rc<Style> {
        Rc::new(Style { display, ..Style::inherit_from(&self.b[parent].style) })
    }

    fn text_box(&mut self, parent: usize, node: Option<usize>, text: &str) -> usize {
        let style = self.derived(parent, Display::Inline);
        let id = self.push(node, style, Kind::Text, parent);
        self.b[id].text = text.to_string();
        id
    }

    /// Number of a list item or of an element among its siblings.
    fn ordinal(&self, node: usize) -> i32 {
        let doc = self.input.doc;
        let Some(up) = doc.nodes[node].parent else { return 1; };
        let mut value = doc.attr(up, "start").and_then(|start| start.trim().parse::<i32>().ok()).unwrap_or(1) - 1;
        for child in &doc.nodes[up].children {
            if doc.nodes[*child].tag == doc.nodes[node].tag && doc.nodes[*child].is_element {
                value = doc.attr(*child, "value").and_then(|value| value.trim().parse().ok()).unwrap_or(value + 1);
            }
            if *child == node { break; }
        }
        value
    }

    fn build(&mut self, node: usize, parent: usize, depth: usize, out: &mut Vec<usize>) {
        let doc = self.input.doc;
        let entry = &doc.nodes[node];
        if !entry.is_element {
            if !entry.text.is_empty() { let id = self.text_box(parent, Some(node), &entry.text); out.push(id); }
            return;
        }
        let Some(style) = self.styles.nodes[node].clone() else { return; };
        match style.display {
            Display::None | Display::Column => return,
            Display::Contents => { let kids = self.build_kids(node, parent, depth); out.extend(kids); return; }
            _ => {}
        }
        let attr = |name: &str| doc.attr(node, name).unwrap_or("");
        let kind = match entry.tag.as_str() {
            "br" => Kind::Break,
            "wbr" => { let id = self.text_box(parent, Some(node), "\u{200B}"); out.push(id); return; }
            "img" => Kind::Image(image_source(doc, node, self.media.width)),
            "svg" => Kind::Svg,
            "video" => Kind::Video,
            "canvas" => Kind::Image(String::new()),
            "textarea" => Kind::Control(Control::Area),
            "select" => Kind::Control(Control::Select),
            "progress" | "meter" => Kind::Control(Control::Progress),
            "input" => match attr("type").to_ascii_lowercase().as_str() {
                "checkbox" => Kind::Control(Control::Check), "radio" => Kind::Control(Control::Radio), "range" => Kind::Control(Control::Range),
                "color" => Kind::Control(Control::Color), "image" => Kind::Image(attr("src").to_string()),
                "submit" | "button" | "reset" | "file" => kind_of(style.display),
                _ => Kind::Control(Control::Text),
            },
            _ => kind_of(style.display),
        };
        let id = self.push(Some(node), style.clone(), kind.clone(), parent);
        out.push(id);
        let mut own: Option<String> = None;
        match (&kind, entry.tag.as_str()) {
            (Kind::Break, _) | (Kind::Svg, _) | (Kind::Video, _) => return,
            (Kind::Image(source), _) => {
                // The text stands in for a picture that is not there.
                if !source.is_empty() && !self.input.images.contains_key(source) { self.wanted.insert(source.clone()); }
                if self.input.images.contains_key(source) || attr("alt").is_empty() || !matches!(style.width, Size::Auto) { return; }
                self.b[id].kind = if style.display == Display::Inline { Kind::Inline } else { Kind::Block };
                own = Some(attr("alt").to_string());
            }
            (Kind::Control(Control::Text), _) => {
                let value = attr("value");
                own = Some(if value.is_empty() {
                    if !attr("placeholder").is_empty() { let grey = Style { color: 0xFF75_7575, ..(*style).clone() }; self.b[id].style = Rc::new(grey); }
                    attr("placeholder").to_string()
                } else if attr("type").eq_ignore_ascii_case("password") { value.chars().map(|_| '\u{2022}').collect() } else { value.to_string() });
            }
            (Kind::Control(Control::Area), _) => {
                let text = doc.text_content(node);
                own = Some(if text.is_empty() { attr("placeholder").to_string() } else { text.strip_prefix('\n').unwrap_or(&text).to_string() });
            }
            (Kind::Control(Control::Select), _) => {
                let options: Vec<usize> = doc.elements_in(node, false).into_iter().filter(|child| doc.nodes[*child].tag == "option").collect();
                let chosen = options.iter().find(|child| doc.has_attr(**child, "selected")).or(options.first());
                own = Some(chosen.map(|child| doc.text_content(*child).trim().to_string()).unwrap_or_default());
            }
            (Kind::Control(_), _) => return,
            (_, "input") => own = Some(match (attr("value"), attr("type").to_ascii_lowercase().as_str()) {
                ("", "submit") => "Submit".to_string(), ("", "reset") => "Reset".to_string(), (_, "file") => "Choose file".to_string(), (value, _) => value.to_string() }),
            (_, "iframe" | "object" | "embed") => own = Some(if attr("title").is_empty() { "Embedded page".to_string() } else { attr("title").to_string() }),
            _ => {}
        }
        if let Some(text) = own {
            // A zero width space keeps an empty field one line high.
            let kid = self.text_box(id, None, if text.is_empty() { "\u{200B}" } else { &text });
            self.adopt(id, vec![kid]);
            return;
        }
        if style.display == Display::ListItem {
            let marker = match style.list_style {
                ListStyle::None => None,
                ListStyle::Disc => Some("\u{2022}".to_string()), ListStyle::Circle => Some("\u{25E6}".to_string()), ListStyle::Square => Some("\u{25AA}".to_string()),
                kind => Some(alloc::format!("{}.", counter(self.ordinal(node), kind))),
            };
            self.b[id].marker = marker;
        }
        let mut kids = self.build_kids(node, id, depth);
        if style.list_inside {
            if let Some(marker) = self.b[id].marker.take() { let kid = self.text_box(id, None, &alloc::format!("{}\u{A0}", marker)); kids.insert(0, kid); }
        }
        self.adopt(id, kids);
    }

    fn block_level(&self, id: usize) -> bool {
        let style = &self.b[id].style;
        !style.display.inline_level() && !style.out_of_flow() && style.float == Float::None && !matches!(self.b[id].kind, Kind::Text | Kind::Break)
    }

    fn blank(&self, id: usize) -> bool {
        self.b[id].kind == Kind::Text && !self.b[id].style.white_space.keeps_spaces() && self.b[id].text.chars().all(|ch| ch.is_ascii_whitespace())
    }

    /// Make `kids` the children of `id`, adding the anonymous boxes CSS asks for.
    fn adopt(&mut self, id: usize, kids: Vec<usize>) {
        let kids = match self.b[id].kind {
            Kind::Inline => {
                // A block inside an inline box: treat the inline box as a block.
                if !kids.iter().any(|kid| self.block_level(*kid)) { kids } else {
                    self.b[id].kind = Kind::Block;
                    let style = Style { display: Display::Block, ..(*self.b[id].style).clone() };
                    self.b[id].style = Rc::new(style);
                    self.wrap_runs(id, kids)
                }
            }
            Kind::Flex | Kind::Grid => {
                let mut out: Vec<usize> = Vec::new();
                for kid in kids {
                    if self.b[kid].kind == Kind::Text && self.b[kid].text.chars().all(|ch| ch.is_ascii_whitespace()) { continue; }
                    if matches!(self.b[kid].kind, Kind::Text | Kind::Break) { let wrap = self.wrap(id, vec![kid], Display::Block, Kind::Block); out.push(wrap); } else { out.push(kid); }
                }
                out
            }
            Kind::Table | Kind::RowGroup | Kind::Row => {
                let (display, kind): (Display, Kind) = if self.b[id].kind == Kind::Row { (Display::Cell, Kind::Cell) } else { (Display::Row, Kind::Row) };
                let fits = |bx: &Bx| match kind { Kind::Cell => bx.kind == Kind::Cell, _ => matches!(bx.kind, Kind::Row | Kind::RowGroup) || bx.style.display == Display::Caption };
                let mut out: Vec<usize> = Vec::new();
                let mut run: Vec<usize> = Vec::new();
                for kid in kids {
                    if fits(&self.b[kid]) || self.b[kid].style.out_of_flow() {
                        if !run.is_empty() { let wrap = self.wrap(id, core::mem::take(&mut run), display, kind.clone()); out.push(wrap); }
                        out.push(kid);
                    } else if !self.blank(kid) || !run.is_empty() { run.push(kid); }
                }
                if run.iter().any(|kid| !self.blank(*kid)) { let wrap = self.wrap(id, run, display, kind); out.push(wrap); }
                out
            }
            _ => self.wrap_runs(id, kids),
        };
        for kid in &kids { self.b[*kid].parent = id; }
        self.b[id].kids = kids;
    }

    fn wrap(&mut self, parent: usize, kids: Vec<usize>, display: Display, kind: Kind) -> usize {
        let style = self.derived(parent, display);
        let id = self.push(None, style, kind, parent);
        self.adopt(id, kids);
        id
    }

    /// Mixed content of a block: runs of inline boxes get a block of their own.
    fn wrap_runs(&mut self, id: usize, kids: Vec<usize>) -> Vec<usize> {
        if !kids.iter().any(|kid| self.block_level(*kid)) { return kids; }
        let mut out = Vec::new();
        let mut run: Vec<usize> = Vec::new();
        let flow = |engine: &Self, kid: usize| engine.b[kid].style.out_of_flow() || engine.b[kid].style.float != Float::None;
        let mut close = |engine: &mut Self, run: &mut Vec<usize>, out: &mut Vec<usize>| {
            let run = core::mem::take(run);
            if run.iter().any(|kid| !engine.blank(*kid) && !flow(engine, *kid)) { let wrap = engine.wrap(id, run, Display::Block, Kind::Block); out.push(wrap); }
            else { out.extend(run.into_iter().filter(|kid| !engine.blank(*kid))); }
        };
        for kid in kids {
            if self.block_level(kid) { close(self, &mut run, &mut out); out.push(kid); } else { run.push(kid); }
        }
        close(self, &mut run, &mut out);
        out
    }

    // -- Sizes -------------------------------------------------------------

    /// Padding and border on both sides, `(horizontal, vertical)`.
    fn frame(&self, id: usize, base: i32) -> (i32, i32) {
        let style = &self.b[id].style;
        let side = |side: usize| style.padding[side].resolve(base) + style.border_width(side);
        (side(1) + side(3), side(0) + side(2))
    }

    /// Distance of the content from the top left of the border box.
    fn inner(&self, id: usize, base: i32) -> (i32, i32) {
        let style = &self.b[id].style;
        (style.padding[3].resolve(base) + style.border_width(3), style.padding[0].resolve(base) + style.border_width(0))
    }

    /// A style size as a border box size.
    fn outer(&self, id: usize, size: Size, base: Option<i32>, frame: i32) -> Option<i32> {
        size.resolve(base).map(|value| if self.b[id].style.border_box { value.max(frame) } else { value.max(0) + frame })
    }

    /// `width` within `min-width` and `max-width`.
    fn clamp_width(&mut self, id: usize, width: i32, base: i32) -> i32 {
        let (frame, _) = self.frame(id, base);
        let (low, high) = (self.b[id].style.min_width, self.b[id].style.max_width);
        let mut width = width;
        if !high.is_auto() { let high = self.width_of(id, high, base, frame); width = width.min(high); }
        if !low.is_auto() { let low = self.width_of(id, low, base, frame); width = width.max(low); }
        width.max(0)
    }

    fn width_of(&mut self, id: usize, size: Size, base: i32, frame: i32) -> i32 {
        if let Some(width) = self.outer(id, size, Some(base), frame) { return width; }
        let (min, max) = self.prefer(id);
        match size { Size::MinContent => min, Size::FitContent => max.min(base).max(min), _ => max }
    }

    fn clamp_height(&self, id: usize, height: i32, base: Option<i32>, width_base: i32) -> i32 {
        let (_, frame) = self.frame(id, width_base);
        let style = &self.b[id].style;
        let mut height = height;
        if let Some(high) = self.outer(id, style.max_height, base, frame) { height = height.min(high); }
        if let Some(low) = self.outer(id, style.min_height, base, frame) { height = height.max(low); }
        height
    }

    fn margins(&mut self, id: usize, base: i32) -> [i32; 4] {
        let style = &self.b[id].style;
        let margin = [0, 1, 2, 3].map(|side| style.margin[side].resolve(Some(base)).unwrap_or(0));
        self.b[id].margin = margin;
        margin
    }

    /// Width of a box that shrinks to its content.
    fn shrink(&mut self, id: usize, avail: i32) -> i32 {
        let margin = self.margins(id, avail);
        let (frame, _) = self.frame(id, avail);
        let size = self.b[id].style.width;
        let width = if self.b[id].kind.replaced() { self.replaced(id, avail, None).0 }
            else if size.is_auto() { let (min, max) = self.prefer(id); (avail - margin[1] - margin[3]).min(max).max(min) }
            else { self.width_of(id, size, avail, frame) };
        self.clamp_width(id, width, avail)
    }

    /// Natural size of the content of a replaced box, and its aspect ratio.
    fn natural(&self, id: usize) -> (i32, i32, bool) {
        let bx = &self.b[id];
        let doc = self.input.doc;
        match &bx.kind {
            Kind::Image(source) => self.input.images.get(source).map_or((0, 0, false), |image| (image.width as i32 * PX, image.height as i32 * PX, true)),
            Kind::Video => {
                let (w, h) = bx.node.and_then(|node| self.input.media.get(&node)).copied().unwrap_or((640, 360));
                (w * PX, h * PX, true)
            }
            Kind::Svg => {
                let node = bx.node.unwrap_or(0);
                let view: Vec<i32> = doc.attr(node, "viewbox").unwrap_or("").split([' ', ',']).filter(|part| !part.is_empty()).map(super::svg::fixed).collect();
                if view.len() == 4 && view[2] > 0 && view[3] > 0 {
                    // Without a size an SVG fills the line, like in other browsers.
                    return (view[2] / 4, view[3] / 4, true);
                }
                (300 * PX, 150 * PX, false)
            }
            _ => (bx.style.font_size, bx.style.font_size, false),
        }
    }

    /// Border box size of a replaced element.
    fn replaced(&mut self, id: usize, base: i32, height_base: Option<i32>) -> (i32, i32) {
        let (nw, nh, has_ratio) = self.natural(id);
        let (fw, fh) = self.frame(id, base);
        let style = self.b[id].style.clone();
        // Ratio as a fraction width : height.
        let ratio = if has_ratio && nh > 0 && nw > 0 { Some((nw as i64, nh as i64)) } else { style.aspect.map(|aspect| (aspect as i64, 1000)) };
        let width = self.outer(id, style.width, Some(base), fw);
        let height = self.outer(id, style.height, height_base, fh);
        let tall = |w: i32| ratio.map(|(a, b)| ((w - fw) as i64 * b / a) as i32 + fh);
        let wide = |h: i32| ratio.map(|(a, b)| ((h - fh) as i64 * a / b) as i32 + fw);
        let (mut w, mut h) = match (width, height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, tall(w).unwrap_or(nh + fh)),
            (None, Some(h)) => (wide(h).unwrap_or(nw + fw), h),
            (None, None) if self.b[id].kind == Kind::Svg && has_ratio && style.aspect.is_none() => (base.max(fw), tall(base.max(fw)).unwrap_or(nh)),
            (None, None) => (nw + fw, if has_ratio { nh + fh } else { tall(nw + fw).unwrap_or(nh + fh) }),
        };
        let limited = self.clamp_width(id, w, base);
        if limited != w { w = limited; if height.is_none() { h = tall(w).unwrap_or(h); } }
        let limited = self.clamp_height(id, h, height_base, base);
        if limited != h { h = limited; if width.is_none() { if let Some(wide) = wide(h) { w = self.clamp_width(id, wide, base); } } }
        (w, h)
    }

    /// Size the browser gives a form control of its own accord (content box).
    fn control_size(&self, id: usize) -> Option<(i32, i32)> {
        let bx = &self.b[id];
        let Kind::Control(control) = bx.kind else { return None; };
        let node = bx.node?;
        let number = |name: &str, default: i32| self.input.doc.attr(node, name).and_then(|value| value.trim().parse::<i32>().ok()).filter(|value| *value > 0).unwrap_or(default);
        let digit = self.input.fonts.advance(&bx.style.font(), '0');
        let line = inline::line_height(self.input.fonts, &bx.style);
        match control {
            Control::Text => Some((digit * number("size", 20).min(200), line)),
            Control::Area => Some((digit * number("cols", 20) + 15 * PX, line * number("rows", 2))),
            Control::Select => {
                let doc = self.input.doc;
                let widest = doc.elements_in(node, false).into_iter().filter(|child| doc.nodes[*child].tag == "option")
                    .map(|child| self.input.fonts.width(&bx.style.font(), doc.text_content(child).trim())).max().unwrap_or(0);
                Some((widest + 18 * PX, line))
            }
            _ => None,
        }
    }

    /// Smallest and preferred border box width, without margins.
    fn prefer(&mut self, id: usize) -> (i32, i32) {
        if let Some(found) = self.b[id].prefer { return found; }
        let (frame, _) = self.frame(id, 0);
        let size = self.b[id].style.width;
        let fixed = self.outer(id, size, None, frame);
        let (mut min, mut max) = if let Some(width) = fixed { (width, width) }
            else if self.b[id].kind.replaced() {
                let (width, _) = self.replaced(id, 0, None);
                let (nw, _, ratio) = self.natural(id);
                let width = if width <= frame && ratio && size.is_auto() { nw + frame } else { width };
                // A percentage can shrink to nothing.
                let limit = self.b[id].style.max_width;
                (if matches!(limit, Size::Length(length) if length.percent != 0) || !size.is_auto() { frame } else { width }, width.max(frame))
            } else {
                let (min, max) = self.prefer_content(id);
                (min + frame, max + frame)
            };
        let (low, high) = (self.b[id].style.min_width, self.b[id].style.max_width);
        if let Some(high) = self.outer(id, high, None, frame) { min = min.min(high); max = max.min(high); }
        if let Some(low) = self.outer(id, low, None, frame) { min = min.max(low); max = max.max(low); }
        self.b[id].prefer = Some((min, max));
        (min, max)
    }

    fn prefer_content(&mut self, id: usize) -> (i32, i32) {
        if let Some((width, _)) = self.control_size(id) { return (width, width); }
        match self.b[id].kind {
            Kind::Flex => self.prefer_flex(id),
            Kind::Grid => self.prefer_grid(id),
            Kind::Table => self.prefer_table(id),
            _ if self.lines_inside(id) => self.prefer_inline(id),
            _ => {
                let (mut min, mut max, mut floats) = (0, 0, 0);
                for kid in self.b[id].kids.clone() {
                    if self.b[kid].style.out_of_flow() { continue; }
                    let margin = self.margins(kid, 0);
                    let (a, b) = self.prefer(kid);
                    let side = margin[1] + margin[3];
                    min = min.max(a + side);
                    if self.b[kid].style.float != Float::None { floats += b + side; max = max.max(floats); }
                    else { if self.b[kid].style.clear != Clear::None { floats = 0; } max = max.max(b + side); }
                }
                (min, max)
            }
        }
    }

    // -- Block flow --------------------------------------------------------

    /// True when the content is lines of text rather than blocks.
    fn lines_inside(&self, id: usize) -> bool {
        matches!(self.b[id].kind, Kind::Block | Kind::Cell | Kind::Control(_)) && !self.b[id].kids.is_empty()
            && !self.b[id].kids.iter().any(|kid| self.block_level(*kid))
            && self.b[id].kids.iter().any(|kid| !self.b[*kid].style.out_of_flow())
    }

    /// True when floats and margins do not cross the edge of the box.
    fn isolated(&self, id: usize) -> bool {
        let bx = &self.b[id];
        bx.kind != Kind::Block || bx.style.hide_x || bx.style.hide_y || bx.style.float != Float::None || bx.style.out_of_flow()
            || matches!(bx.style.display, Display::InlineBlock) || id == 0
            || matches!(self.b[bx.parent].kind, Kind::Flex | Kind::Grid)
    }

    /// A block nothing can be seen of: margins collapse through it.
    fn hollow(&self, id: usize) -> bool {
        let bx = &self.b[id];
        let none = |size: Size| matches!(size, Size::Auto) || size == Size::Length(Length::ZERO);
        bx.kind == Kind::Block && !self.isolated(id) && self.frame(id, 0).1 == 0 && none(bx.style.height) && none(bx.style.min_height) && bx.marker.is_none()
            && bx.kids.iter().all(|kid| self.b[*kid].style.out_of_flow() || self.b[*kid].style.float != Float::None
                || (self.block_level(*kid) && self.hollow(*kid)) || self.blank(*kid))
    }

    /// Margin above a block, together with the ones of its first children.
    fn above(&mut self, id: usize, base: i32) -> Margin {
        let mut margin = Margin::default().add(self.margins(id, base)[0]);
        if self.isolated(id) || self.inner(id, base).1 != 0 || self.lines_inside(id) { return margin; }
        for kid in self.b[id].kids.clone() {
            if self.b[kid].style.out_of_flow() || self.b[kid].style.float != Float::None { continue; }
            if self.b[kid].style.clear != Clear::None { break; }
            margin = margin.join(self.above(kid, base));
            if !self.hollow(kid) { break; }
            margin = margin.add(self.b[kid].margin[2]);
        }
        margin
    }

    /// Lay out a box. `width` and `height` force the border box; otherwise the
    /// style and the available width decide. `fx`, `fy` is the place of the box
    /// in the coordinates of `floats`.
    #[allow(clippy::too_many_arguments)]
    fn layout(&mut self, id: usize, avail: i32, height_base: Option<i32>, width: Option<i32>, height: Option<i32>, floats: &mut Floats, fx: i32, fy: i32) {
        let key = (avail, height_base, width, height);
        let isolated = self.isolated(id);
        if isolated && self.b[id].last == Some(key) { return; }
        self.margins(id, avail);
        if self.b[id].kind.replaced() {
            let (w, h) = self.replaced(id, avail, height_base);
            (self.b[id].w, self.b[id].h) = (width.unwrap_or(w), height.unwrap_or(h));
            // A forced width keeps the proportions of a picture.
            if let (Some(forced), None) = (width, height) {
                let (nw, nh, ratio) = self.natural(id);
                if forced != w && ratio && nw > 0 && self.b[id].style.height.is_auto() {
                    let (fw, fh) = self.frame(id, avail);
                    let h = ((forced - fw) as i64 * nh as i64 / nw as i64) as i32 + fh;
                    self.b[id].h = self.clamp_height(id, h, height_base, avail);
                }
            }
            self.b[id].last = Some(key);
            return;
        }
        let (fw, fh) = self.frame(id, avail);
        let (ix, iy) = self.inner(id, avail);
        let style = self.b[id].style.clone();
        let w = width.unwrap_or_else(|| {
            let margin = self.b[id].margin;
            let fill = avail - margin[1] - margin[3];
            let w = if style.width.is_auto() { if self.b[id].kind == Kind::Table { let (min, max) = self.prefer(id); max.min(fill).max(min) }
                else if let (Kind::Control(_), Some((w, _))) = (&self.b[id].kind, self.control_size(id)) { w + fw } else { fill } }
                else { self.width_of(id, style.width, avail, fw) };
            self.clamp_width(id, w, avail)
        });
        self.b[id].w = w;
        let content_w = (w - fw).max(0);
        // A definite height: forced, from the style, or from the aspect ratio.
        let definite = height.or_else(|| self.outer(id, style.height, height_base, fh).map(|h| self.clamp_height(id, h, height_base, avail)))
            .or_else(|| style.aspect.filter(|_| style.height.is_auto() && self.b[id].kind != Kind::Table).map(|ratio| {
                let h = if style.border_box { (w as i64 * 1000 / ratio as i64) as i32 } else { (content_w as i64 * 1000 / ratio as i64) as i32 + fh };
                self.clamp_height(id, h, height_base, avail) }));
        let inner_h = definite.map(|h| (h - fh).max(0));
        let least = self.outer(id, style.min_height, height_base, fh).map_or(0, |h| (h - fh).max(0));
        self.b[id].lines.clear();
        self.b[id].baseline = None;
        self.b[id].below = Margin::default();
        let mut own = Floats::default();
        let (floats, fx, fy) = if isolated { (&mut own, 0, 0) } else { (floats, fx, fy) };
        let mut content_h = match self.b[id].kind {
            Kind::Flex => self.flex(id, ix, iy, content_w, inner_h, least),
            Kind::Grid => self.grid(id, ix, iy, content_w, inner_h, least),
            Kind::Table => self.table(id, ix, iy, content_w, inner_h),
            _ if self.lines_inside(id) => self.inline(id, ix, iy, content_w, inner_h, floats, fx, fy),
            _ => self.block(id, ix, iy, content_w, inner_h, floats, fx, fy),
        };
        if isolated { content_h = content_h.max(floats.bottom() - iy); }
        if let Some((_, natural)) = self.control_size(id) { if definite.is_none() { content_h = natural; } }
        self.b[id].extent = (ix + content_w, iy + content_h);
        let h = definite.unwrap_or_else(|| self.clamp_height(id, content_h + fh, height_base, avail));
        self.b[id].h = h;
        // Buttons and one-line fields centre their content.
        let centred = matches!(self.b[id].kind, Kind::Control(Control::Text | Control::Select))
            || self.b[id].node.is_some_and(|node| matches!(self.input.doc.nodes[node].tag.as_str(), "button" | "input" | "iframe")) && self.b[id].kind == Kind::Block;
        if centred && content_h != h - fh { self.shift(id, (h - fh - content_h) / 2); }
        let bottom = self.b[id].margin[2];
        let through = !isolated && definite.is_none() && fh - iy == 0 && least == 0;
        self.b[id].below = if through { self.b[id].below.add(bottom) } else { Margin::default().add(bottom) };
        self.b[id].last = Some(key);
    }

    /// Height of a box for a forced width, from memory when it is known.
    fn measure(&mut self, id: usize, avail: i32, height_base: Option<i32>, width: i32) -> i32 {
        let key = (avail, height_base, Some(width), None);
        if let Some((_, height)) = self.b[id].measured.iter().find(|(known, _)| *known == key) { return *height; }
        self.layout(id, avail, height_base, Some(width), None, &mut Floats::default(), 0, 0);
        let height = self.b[id].h;
        self.b[id].measured.push((key, height));
        height
    }

    /// Move the content of a box down.
    fn shift(&mut self, id: usize, by: i32) {
        if by == 0 { return; }
        for line in &mut self.b[id].lines { line.y += by; line.baseline += by; for piece in &mut line.pieces { piece.y += by; } }
        let mut open = self.b[id].kids.clone();
        while let Some(kid) = open.pop() {
            self.b[kid].y += by;
            self.b[kid].stay.1 += by;
            // Boxes inside inline boxes are placed relative to this one too.
            if self.b[kid].kind == Kind::Inline { open.extend(self.b[kid].kids.iter().copied()); }
        }
        if let Some((first, last)) = &mut self.b[id].baseline { *first += by; *last += by; }
    }

    /// Children of a block, one below the other. Returns the content height.
    #[allow(clippy::too_many_arguments)]
    fn block(&mut self, id: usize, ix: i32, iy: i32, w: i32, inner_h: Option<i32>, floats: &mut Floats, fx: i32, fy: i32) -> i32 {
        let mut y = iy;
        let mut margin = Margin::default();
        let mut at_top = !self.isolated(id) && iy == 0;
        for kid in self.b[id].kids.clone() {
            let style = self.b[kid].style.clone();
            if style.out_of_flow() { self.b[kid].stay = (ix, y + if at_top { 0 } else { margin.value() }); continue; }
            if style.float != Float::None {
                let top = y + if at_top { 0 } else { margin.value() };
                self.place_float(kid, ix, w, inner_h, fy + top, floats, fx, fy);
                continue;
            }
            let above = self.above(kid, w);
            let mut top = y;
            if !at_top { margin = margin.join(above); top = y + margin.value(); }
            if style.clear != Clear::None { let edge = floats.clear(style.clear).saturating_sub(fy); if edge > top { top = edge; at_top = false; } }
            let m = self.b[kid].margin;
            let (mut x, mut room) = (ix, w);
            let mut forced = None;
            if self.isolated(kid) && !floats.list.is_empty() {
                // It may not overlap a float: use the space beside it, or go below.
                let need = if style.width.is_auto() { self.prefer(kid).0 } else { self.shrink(kid, w) } + m[1] + m[3];
                loop {
                    let (left, right) = floats.band(fy + top, PX, fx + ix, fx + ix + w);
                    if right - left >= need || (left, right) == (fx + ix, fx + ix + w) {
                        if style.width.is_auto() && self.b[kid].kind != Kind::Table && !self.b[kid].kind.replaced() { forced = Some(self.clamp_width(kid, right - left - m[1] - m[3], w)); }
                        x = left - fx;
                        room = right - left;
                        break;
                    }
                    match floats.next_edge(fy + top) { Some(edge) => top = edge - fy, None => break }
                }
            }
            self.layout(kid, w, inner_h, forced, None, floats, fx + x + m[3], fy + top);
            let free = room - self.b[kid].w - m[1] - m[3];
            let shift = match (style.margin[3].is_auto(), style.margin[1].is_auto()) {
                (true, true) => free.max(0) / 2, (true, false) => free.max(0),
                (false, false) if self.b[id].style.text_align == TextAlign::Center && self.b[id].node.is_some_and(|node| self.input.doc.nodes[node].tag == "center") => free.max(0) / 2,
                _ => 0,
            };
            self.b[kid].x = x + m[3] + shift;
            self.b[kid].y = top;
            if self.hollow(kid) { if !at_top { margin = margin.join(self.b[kid].below); } continue; }
            y = top + self.b[kid].h;
            margin = self.b[kid].below;
            at_top = false;
            let base = self.b[kid].baseline;
            if let Some((first, last)) = base {
                let known = self.b[id].baseline.map_or(first + top, |(first, _)| first);
                self.b[id].baseline = Some((known, last + top));
            }
        }
        let style = &self.b[id].style;
        let open = !self.isolated(id) && inner_h.is_none() && style.padding[2].resolve(w) + style.border_width(2) == 0
            && matches!(style.min_height, Size::Auto | Size::Length(Length::ZERO));
        if open { self.b[id].below = margin; } else if !at_top { y += margin.value(); }
        (y - iy).max(0)
    }

    /// Put a float at `top` (in float coordinates) or below what is there.
    #[allow(clippy::too_many_arguments)]
    fn place_float(&mut self, id: usize, ix: i32, w: i32, inner_h: Option<i32>, top: i32, floats: &mut Floats, fx: i32, fy: i32) {
        let width = self.shrink(id, w);
        self.layout(id, w, inner_h, Some(width), None, &mut Floats::default(), 0, 0);
        let m = self.b[id].margin;
        let (width, height) = (self.b[id].w + m[1] + m[3], self.b[id].h + m[0] + m[2]);
        let left = self.b[id].style.float == Float::Left;
        // A float is never higher than one that came before it.
        let mut y = floats.list.iter().map(|item| item.y0).max().unwrap_or(i32::MIN).max(top).max(floats.clear(self.b[id].style.clear));
        let (x0, x1) = (fx + ix, fx + ix + w);
        let x = loop {
            let (l, r) = floats.band(y, height, x0, x1);
            if r - l >= width || (l, r) == (x0, x1) { break if left { l } else { r - width }; }
            match floats.next_edge(y) { Some(edge) => y = edge, None => break if left { l } else { r - width } }
        };
        if width > 0 && height > 0 { floats.list.push(FloatBox { left, x0: x, x1: x + width, y0: y, y1: y + height }); }
        (self.b[id].x, self.b[id].y) = (x + m[3] - fx, y + m[0] - fy);
    }

    // -- Positioned boxes --------------------------------------------------

    /// The nearest ancestor boxes are placed in.
    fn origin(&self, id: usize) -> usize {
        let mut up = self.b[id].parent;
        while self.b[up].kind == Kind::Inline && up != 0 { up = self.b[up].parent; }
        up
    }

    /// Place of the border box on the page.
    fn place(&self, id: usize) -> (i32, i32) {
        let (mut x, mut y, mut at) = (0, 0, id);
        while at != 0 { x += self.b[at].x; y += self.b[at].y; at = self.origin(at); }
        (x, y)
    }

    /// Apply relative offsets and transforms, then place the absolute boxes.
    fn settle(&mut self, root: usize) {
        let mut open = vec![root];
        let mut absolute = Vec::new();
        while let Some(id) = open.pop() {
            for kid in self.b[id].kids.clone() {
                let style = self.b[kid].style.clone();
                if style.out_of_flow() { absolute.push(kid); continue; }
                if style.position == Position::Relative {
                    let base = &self.b[self.origin(kid)];
                    let (w, h) = (base.w, base.h);
                    let offset = |near: Size, far: Size, base: i32| near.resolve(Some(base)).or_else(|| far.resolve(Some(base)).map(|value| -value)).unwrap_or(0);
                    self.b[kid].x += offset(style.inset[3], style.inset[1], w);
                    self.b[kid].y += offset(style.inset[0], style.inset[2], h);
                }
                self.translate(kid);
                open.push(kid);
            }
        }
        // `open` walks last to first; the document order matters for painting only.
        for id in absolute { self.place_absolute(id); self.translate(id); self.settle(id); }
    }

    fn translate(&mut self, id: usize) {
        let (dx, dy) = self.b[id].style.translate;
        if (dx, dy) != (Length::ZERO, Length::ZERO) { let (w, h) = (self.b[id].w, self.b[id].h); self.b[id].x += dx.resolve(w); self.b[id].y += dy.resolve(h); }
    }

    fn place_absolute(&mut self, id: usize) {
        let style = self.b[id].style.clone();
        // The containing block: the page or the nearest positioned ancestor.
        let mut up = self.b[id].parent;
        while up != 0 && (style.position == Position::Fixed || !holds(&self.b[up].style)) { up = self.b[up].parent; }
        let (cx, cy, cw, ch) = if up == 0 { (0, 0, self.media.width * PX, self.media.height * PX) } else {
            let (x, y) = self.place(up);
            let holder = &self.b[up];
            let edge = |side: usize| holder.style.border_width(side);
            (x + edge(3), y + edge(0), holder.w - edge(1) - edge(3), holder.h - edge(0) - edge(2))
        };
        let margin = self.margins(id, cw);
        let [top, right, bottom, left] = [(0, ch), (1, cw), (2, ch), (3, cw)].map(|(side, base)| style.inset[side].resolve(Some(base)));
        let (fw, fh) = self.frame(id, cw);
        let replaced = self.b[id].kind.replaced();
        let width = if replaced { let (w, _) = self.replaced(id, cw, Some(ch)); w }
            else if style.width.is_auto() && style.aspect.is_some() && !style.height.is_auto() {
                let h = self.outer(id, style.height, Some(ch), fh).unwrap_or(0);
                (h as i64 * style.aspect.unwrap_or(1000) as i64 / 1000) as i32
            }
            else if let (true, Some(left), Some(right)) = (style.width.is_auto() && self.b[id].kind != Kind::Table, left, right) { (cw - left - right - margin[1] - margin[3]).max(fw) }
            else if style.width.is_auto() { let (min, max) = self.prefer(id); max.min(cw - left.unwrap_or(0) - right.unwrap_or(0) - margin[1] - margin[3]).max(min) }
            else { self.width_of(id, style.width, cw, fw) };
        let width = self.clamp_width(id, width, cw);
        let height = match (top, bottom) {
            (Some(top), Some(bottom)) if style.height.is_auto() && !replaced && style.aspect.is_none() =>
                Some(self.clamp_height(id, (ch - top - bottom - margin[0] - margin[2]).max(fh), Some(ch), cw)),
            _ => None,
        };
        self.layout(id, cw, Some(ch), Some(width), height, &mut Floats::default(), 0, 0);
        let (w, h) = (self.b[id].w, self.b[id].h);
        let origin = self.origin(id);
        let (ox, oy) = self.place(origin);
        let stay = self.b[id].stay;
        let place = |near: Option<i32>, far: Option<i32>, before: i32, after: i32, auto: (bool, bool), size: i32, room: i32, start: i32, stay: i32| match (near, far) {
            (Some(near), Some(far)) if auto.0 && auto.1 => start + near + ((room - near - far - size) / 2).max(0),
            (Some(near), Some(far)) if auto.0 => start + room - far - size - after - near.min(0),
            (Some(near), _) => start + near + before,
            (None, Some(far)) => start + room - far - size - after,
            (None, None) => stay + before,
        };
        let auto = |a: usize, b: usize| (style.margin[a].is_auto(), style.margin[b].is_auto());
        let x = place(left, right, margin[3], margin[1], auto(3, 1), w, cw, cx, ox + stay.0);
        let y = place(top, bottom, margin[0], margin[2], auto(0, 2), h, ch, cy, oy + stay.1);
        (self.b[id].x, self.b[id].y) = (x - ox, y - oy);
    }

    /// How a flex or grid item lines up across the line.
    fn align_of(&self, container: usize, id: usize) -> Align {
        match (self.b[id].style.align_self, self.b[container].style.align_items) { (Align::Auto, Align::Auto) => Align::Stretch, (Align::Auto, align) => align, (align, _) => align }
    }
}

/// True for a box that absolute boxes refer to.
fn holds(style: &Style) -> bool { style.positioned() || style.translate != (Length::ZERO, Length::ZERO) || style.scale != 1000 }

fn kind_of(display: Display) -> Kind {
    match display {
        Display::Inline => Kind::Inline,
        Display::Flex | Display::InlineFlex => Kind::Flex,
        Display::Grid | Display::InlineGrid => Kind::Grid,
        Display::Table | Display::InlineTable => Kind::Table,
        Display::RowGroup => Kind::RowGroup, Display::Row => Kind::Row, Display::Cell => Kind::Cell,
        _ => Kind::Block,
    }
}

/// Text of a counter in one of the list styles.
fn counter(value: i32, style: ListStyle) -> String {
    let letters = |first: u8| {
        let (mut value, mut out) = (value, Vec::new());
        while value > 0 { value -= 1; out.push(first + (value % 26) as u8); value /= 26; }
        out.reverse();
        String::from_utf8(out).unwrap_or_default()
    };
    match style {
        ListStyle::LowerAlpha => letters(b'a'),
        ListStyle::UpperAlpha => letters(b'A'),
        ListStyle::LowerRoman | ListStyle::UpperRoman if (1..4000).contains(&value) => {
            let mut rest = value;
            let mut out = String::new();
            for (size, text) in [(1000, "m"), (900, "cm"), (500, "d"), (400, "cd"), (100, "c"), (90, "xc"), (50, "l"), (40, "xl"), (10, "x"), (9, "ix"), (5, "v"), (4, "iv"), (1, "i")] {
                while rest >= size { out.push_str(text); rest -= size; }
            }
            if style == ListStyle::UpperRoman { out.to_ascii_uppercase() } else { out }
        }
        _ => value.to_string(),
    }
}

/// Address of the picture for an `<img>`: `src`, or the best `srcset` entry.
pub fn image_source(doc: &Document, node: usize, width: i32) -> String {
    let src = doc.attr(node, "src").unwrap_or("").trim();
    // Pages that load pictures late keep the address in a data attribute.
    let lazy = src.is_empty() || src.starts_with("data:image/gif") || src.starts_with("data:image/svg");
    if lazy { for name in ["data-src", "data-original", "data-lazy-src"] { if let Some(found) = doc.attr(node, name).filter(|found| !found.trim().is_empty()) { return found.trim().to_string(); } } }
    let set = doc.attr(node, "srcset").or_else(|| doc.attr(node, "data-srcset")).unwrap_or("");
    if src.is_empty() {
        let mut best: Option<(i32, &str)> = None;
        for entry in set.split(", ") {
            let mut parts = entry.trim().trim_end_matches(',').split_ascii_whitespace();
            let Some(url) = parts.next() else { continue; };
            let size = parts.next().and_then(|size| size.trim_end_matches(['w', 'x']).parse::<i32>().ok()).unwrap_or(1);
            let better = match best { None => true, Some((known, _)) => if known > width { size < known } else { size > known && size <= width.max(2) } };
            if better { best = Some((size, url)); }
        }
        if let Some((_, url)) = best { return url.to_string(); }
    }
    src.to_string()
}

/// True when white space at the end of a line keeps its width.
fn hangs(space: WhiteSpace) -> bool { !space.keeps_spaces() }
