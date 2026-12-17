//! Block/inline layout and painting for the native browser.
//!
//! The engine is intentionally small: block flow with margins, padding and
//! borders; inline word wrapping; headings, paragraphs, lists, `<pre>`, links,
//! simple tables, `<hr>` and `<img>` boxes. It produces a tree of positioned
//! boxes that host tests can inspect, and paints that tree into the existing
//! `gfx::Surface` with the fixed 8x16 font.

use super::css::{
    self, BorderStyle, Clear, Display, Float, ListStyle, Size, Style, TextAlign, WhiteSpace,
};
use super::html::{self, Document};
use super::image::Image;
use crate::gfx::{Rect, Surface};
use crate::terminal::font8x16;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Debug)]
pub struct LayoutBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub kind: BoxKind,
    pub style: Style,
    pub node: Option<usize>,
    pub children: Vec<LayoutBox>,
}

#[derive(Clone, Debug)]
pub enum BoxKind {
    Block,
    Inline,
    Text {
        text: String,
        scale: i32,
        bold: bool,
        italic: bool,
        underline: bool,
    },
    Image {
        src: String,
        alt: String,
        image: Option<Image>,
        natural_w: i32,
        natural_h: i32,
    },
    Hr,
    ListMarker {
        text: String,
    },
    TableRow,
    TableCell,
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub root: LayoutBox,
    pub width: i32,
    pub height: i32,
    pub page_background: u32,
    pub images: Vec<(String, Image)>,
}

impl Layout {
    pub fn build(html_text: &str, images: &[(String, Image)], viewport_width: i32) -> Layout {
        let doc = html::parse(html_text);
        Layout::build_document(&doc, images, viewport_width)
    }

    pub fn build_document(doc: &Document, images: &[(String, Image)], viewport_width: i32) -> Layout {
        let mut sheets = Vec::new();
        let mut order = 0usize;
        for css_text in doc.style_texts() {
            let sheet = css::parse_stylesheet(&css_text, order);
            order += sheet.rules.len();
            sheets.push(sheet);
        }
        let styles = css::compute_styles(doc, &sheets);
        let builder = Builder {
            doc,
            styles: &styles,
            images,
        };
        let width = viewport_width.max(1);
        let mut root = builder.layout_block(doc.root, width, 0, 0, None, None);
        root.node = None;
        let mut page_background = 0xffff_ffffu32;
        if let Some(html_node) = doc.find_tag("html") {
            if let Some(color) = styles.get(html_node).and_then(|style| style.background) {
                page_background = color;
            }
        }
        if let Some(body_node) = doc.find_tag("body") {
            if let Some(color) = styles.get(body_node).and_then(|style| style.background) {
                page_background = color;
            }
        }
        let height = (root.y + root.h + root.style.margin_bottom).max(1);
        Layout {
            root,
            width,
            height,
            page_background,
            images: images.to_vec(),
        }
    }

    /// Find the deepest painted DOM node under a page-space point.
    pub fn hit_node(&self, x: i32, y: i32) -> Option<usize> {
        hit_box(&self.root, 0, 0, x, y)
    }

    /// Bounding rectangle of the first box that belongs to `node`.
    pub fn node_rect(&self, node: usize) -> Option<(i32, i32, i32, i32)> {
        find_node_rect(&self.root, 0, 0, node)
    }

    pub fn paint_with_focus(
        &self,
        surface: &mut Surface,
        origin_x: i32,
        origin_y: i32,
        viewport_w: i32,
        viewport_h: i32,
        scroll_y: i32,
        focus_node: Option<usize>,
    ) {
        self.paint(surface, origin_x, origin_y, viewport_w, viewport_h, scroll_y);
        if let Some(node) = focus_node {
            if let Some((x, y, w, h)) = self.node_rect(node) {
                let top = origin_y + y - scroll_y;
                let left = origin_x + x;
                let clip = Rect::new(origin_x, origin_y, viewport_w, viewport_h);
                if h > 0 && w > 0 {
                    let color = 0xff00_78d4;
                    fill_clipped(surface, Rect::new(left - 2, top - 2, w + 4, 2), color, clip);
                    fill_clipped(surface, Rect::new(left - 2, top + h, w + 4, 2), color, clip);
                    fill_clipped(surface, Rect::new(left - 2, top, 2, h), color, clip);
                    fill_clipped(surface, Rect::new(left + w, top, 2, h), color, clip);
                }
            }
        }
    }

    pub fn scroll_lines(&self) -> usize {
        ((self.height + 23) / 24).max(1) as usize
    }

    pub fn text_lines(&self) -> Vec<String> {
        let mut runs: Vec<(i32, i32, String)> = Vec::new();
        collect_text_runs(&self.root, &mut runs);
        runs.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        let mut lines: Vec<String> = Vec::new();
        let mut current_y: Option<i32> = None;
        let mut current = String::new();
        for (y, _x, text) in runs {
            if current_y != Some(y) {
                if current_y.is_some() {
                    lines.push(current.trim_end().to_string());
                }
                current.clear();
                current_y = Some(y);
            }
            current.push_str(&text);
        }
        if current_y.is_some() {
            lines.push(current.trim_end().to_string());
        }
        lines
    }

    pub fn all_text(&self) -> String {
        self.text_lines().join("\n")
    }

    pub fn find_text(&self, needle: &str) -> bool {
        self.all_text().contains(needle)
    }

    pub fn paint(
        &self,
        surface: &mut Surface,
        origin_x: i32,
        origin_y: i32,
        viewport_w: i32,
        viewport_h: i32,
        scroll_y: i32,
    ) {
        let clip = Rect::new(origin_x, origin_y, viewport_w, viewport_h);
        if clip.is_empty() {
            return;
        }
        surface.fill_rect(clip, self.page_background);
        paint_box(
            surface,
            &self.root,
            origin_x,
            origin_y - scroll_y,
            clip,
            &self.images,
        );
        if self.height > viewport_h && viewport_h > 0 && viewport_w > 12 {
            let track = Rect::new(origin_x + viewport_w - 8, origin_y, 8, viewport_h);
            surface.fill_rect(track, 0xffe6_e6e6);
            let track_h = viewport_h as i64;
            let content_h = self.height.max(1) as i64;
            let thumb_h = (track_h * track_h / content_h).clamp(24, track_h) as i32;
            let max_scroll = (self.height - viewport_h).max(1) as i64;
            let scroll = scroll_y.clamp(0, (self.height - viewport_h).max(0)) as i64;
            let thumb_y = origin_y
                + ((scroll * (viewport_h - thumb_h).max(0) as i64) / max_scroll) as i32;
            surface.fill_rect(
                Rect::new(origin_x + viewport_w - 8, thumb_y, 8, thumb_h),
                0xff80_8080,
            );
        }
    }
}

fn collect_text_runs(b: &LayoutBox, out: &mut Vec<(i32, i32, String)>) {
    match &b.kind {
        BoxKind::Text { text, .. } => out.push((b.y, b.x, text.clone())),
        BoxKind::ListMarker { text } => out.push((b.y, b.x, text.clone())),
        _ => {}
    }
    for child in &b.children {
        collect_text_runs(child, out);
    }
}

fn hit_box(b: &LayoutBox, _ox: i32, _oy: i32, x: i32, y: i32) -> Option<usize> {
    if b.w <= 0 || b.h <= 0 || x < b.x || x >= b.x + b.w || y < b.y || y >= b.y + b.h {
        return None;
    }
    for child in &b.children {
        if let Some(node) = hit_box(child, 0, 0, x, y) {
            return Some(node);
        }
    }
    b.node
}

fn find_node_rect(
    b: &LayoutBox,
    _ox: i32,
    _oy: i32,
    node: usize,
) -> Option<(i32, i32, i32, i32)> {
    if b.node == Some(node) && b.w > 0 && b.h > 0 {
        return Some((b.x, b.y, b.w, b.h));
    }
    for child in &b.children {
        if let Some(rect) = find_node_rect(child, 0, 0, node) {
            return Some(rect);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Layout builder
// ---------------------------------------------------------------------------

struct Builder<'a> {
    doc: &'a Document,
    styles: &'a [Style],
    images: &'a [(String, Image)],
}

enum InlineItem {
    Text {
        node: Option<usize>,
        text: String,
        style: Style,
    },
    Image {
        node: Option<usize>,
        src: String,
        alt: String,
        image: Option<Image>,
        width: i32,
        height: i32,
        style: Style,
    },
    Atomic { boxed: LayoutBox },
    Break,
}

struct Placed {
    x: i32,
    w: i32,
    h: i32,
    kind: PlacedKind,
    style: Style,
}

enum PlacedKind {
    Text {
        node: Option<usize>,
        text: String,
        scale: i32,
        bold: bool,
        italic: bool,
        underline: bool,
    },
    Image {
        node: Option<usize>,
        src: String,
        alt: String,
        image: Option<Image>,
        natural_w: i32,
        natural_h: i32,
    },
    Atomic(LayoutBox),
}

struct Line {
    items: Vec<Placed>,
    width: i32,
    height: i32,
}

impl Line {
    fn new() -> Self {
        Line {
            items: Vec::new(),
            width: 0,
            height: 0,
        }
    }
}

struct InlineFlow<'a> {
    lines: Vec<Line>,
    line: Line,
    pending_space: bool,
    content_w: i32,
    block_style: &'a Style,
}

impl<'a> InlineFlow<'a> {
    fn new(content_w: i32, block_style: &'a Style) -> Self {
        InlineFlow {
            lines: Vec::new(),
            line: Line::new(),
            pending_space: false,
            content_w: content_w.max(1),
            block_style,
        }
    }

    fn finish_line(&mut self) {
        let mut line = core::mem::replace(&mut self.line, Line::new());
        if line.height == 0 {
            line.height = self.block_style.line_height_px().max(16);
        }
        self.lines.push(line);
        self.pending_space = false;
    }

    fn push_text(&mut self, node: Option<usize>, text: &str, width: i32, style: &Style) {
        if width <= 0 || text.is_empty() {
            return;
        }
        let height = style.line_height_px().max(text_height(style));
        let placed = Placed {
            x: self.line.width,
            w: width,
            h: height,
            kind: PlacedKind::Text {
                node,
                text: text.to_string(),
                scale: style.text_scale(),
                bold: style.bold,
                italic: style.italic,
                underline: style.underline,
            },
            style: style.clone(),
        };
        self.line.items.push(placed);
        self.line.width += width;
        self.line.height = self.line.height.max(height);
    }

    fn place_word(&mut self, node: Option<usize>, word: &str, style: &Style) {
        if word.is_empty() {
            return;
        }
        let word_w = text_width(word, style);
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if self.line.width > 0 && self.line.width + space_w + word_w > self.content_w {
            self.finish_line();
        }
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if space_w > 0 {
            self.push_text(node, " ", space_w, style);
        }
        if word_w <= self.content_w - self.line.width {
            self.push_text(node, word, word_w, style);
        } else {
            let mut chunk = String::new();
            for ch in word.chars() {
                let mut candidate = chunk.clone();
                candidate.push(ch);
                let candidate_w = text_width(&candidate, style);
                if !chunk.is_empty() && self.line.width + candidate_w > self.content_w {
                    let chunk_w = text_width(&chunk, style);
                    self.push_text(node, &chunk, chunk_w, style);
                    self.finish_line();
                    chunk.clear();
                }
                chunk.push(ch);
            }
            if !chunk.is_empty() {
                let chunk_w = text_width(&chunk, style);
                if self.line.width > 0 && self.line.width + chunk_w > self.content_w {
                    self.finish_line();
                }
                self.push_text(node, &chunk, chunk_w, style);
            }
        }
        self.pending_space = false;
    }

    fn place_preserved(&mut self, node: Option<usize>, text: &str, style: &Style) {
        if text.is_empty() {
            return;
        }
        let width = text_width(text, style);
        if self.line.width > 0 && self.line.width + width > self.content_w {
            self.finish_line();
        }
        if width <= self.content_w - self.line.width {
            self.push_text(node, text, width, style);
            return;
        }
        let mut chunk = String::new();
        for ch in text.chars() {
            let mut candidate = chunk.clone();
            candidate.push(ch);
            let candidate_w = text_width(&candidate, style);
            if !chunk.is_empty() && self.line.width + candidate_w > self.content_w {
                let chunk_w = text_width(&chunk, style);
                self.push_text(node, &chunk, chunk_w, style);
                self.finish_line();
                chunk.clear();
            }
            chunk.push(ch);
        }
        if !chunk.is_empty() {
            let chunk_w = text_width(&chunk, style);
            if self.line.width > 0 && self.line.width + chunk_w > self.content_w {
                self.finish_line();
            }
            self.push_text(node, &chunk, chunk_w, style);
        }
    }

    fn place_image(
        &mut self,
        node: Option<usize>,
        src: String,
        alt: String,
        image: Option<Image>,
        mut width: i32,
        height: i32,
        style: &Style,
    ) {
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if self.line.width > 0 && self.line.width + space_w + width > self.content_w {
            self.finish_line();
        }
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if space_w > 0 {
            self.line.width += space_w;
        }
        width = width.clamp(1, self.content_w.max(1));
        let natural_w = image.as_ref().map(|img| img.width as i32).unwrap_or(0);
        let natural_h = image.as_ref().map(|img| img.height as i32).unwrap_or(0);
        let placed = Placed {
            x: self.line.width,
            w: width,
            h: height.max(1),
            kind: PlacedKind::Image {
                node,
                src,
                alt,
                image,
                natural_w,
                natural_h,
            },
            style: style.clone(),
        };
        self.line.items.push(placed);
        self.line.width += width;
        self.line.height = self.line.height.max(height.max(1));
        self.pending_space = false;
    }

    fn place_atomic(&mut self, mut boxed: LayoutBox, style: &Style) {
        let mut width = boxed.w.max(1);
        let height = boxed.h.max(1);
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if self.line.width > 0 && self.line.width + space_w + width > self.content_w {
            self.finish_line();
        }
        let space_w = if self.pending_space && self.line.width > 0 {
            text_width(" ", style)
        } else {
            0
        };
        if space_w > 0 {
            self.line.width += space_w;
        }
        if width > self.content_w {
            width = self.content_w.max(1);
            boxed.w = width;
        }
        let placed = Placed {
            x: self.line.width,
            w: width,
            h: height,
            kind: PlacedKind::Atomic(boxed),
            style: style.clone(),
        };
        self.line.items.push(placed);
        self.line.width += width;
        self.line.height = self.line.height.max(height);
        self.pending_space = false;
    }

    fn finish(mut self, content_x: i32, content_y: i32) -> (Vec<LayoutBox>, i32) {
        if !self.line.items.is_empty() || self.line.width > 0 || self.line.height > 0 {
            self.finish_line();
        }
        let mut boxes = Vec::new();
        let mut y = 0i32;
        for line in self.lines {
            let line_h = line.height.max(self.block_style.line_height_px()).max(1);
            let offset = match self.block_style.text_align {
                TextAlign::Left => 0,
                TextAlign::Center => ((self.content_w - line.width) / 2).max(0),
                TextAlign::Right => (self.content_w - line.width).max(0),
            };
            for placed in line.items {
                let x = content_x + offset + placed.x;
                let item_y = content_y + y + ((line_h - placed.h) / 2).max(0);
                match placed.kind {
                    PlacedKind::Text {
                        node,
                        text,
                        scale,
                        bold,
                        italic,
                        underline,
                    } => boxes.push(LayoutBox {
                        x,
                        y: item_y,
                        w: placed.w,
                        h: placed.h,
                        kind: BoxKind::Text {
                            text,
                            scale,
                            bold,
                            italic,
                            underline,
                        },
                        style: placed.style,
                        node,
                        children: Vec::new(),
                    }),
                    PlacedKind::Image {
                        node,
                        src,
                        alt,
                        image,
                        natural_w,
                        natural_h,
                    } => boxes.push(LayoutBox {
                        x,
                        y: item_y,
                        w: placed.w,
                        h: placed.h,
                        kind: BoxKind::Image {
                            src,
                            alt,
                            image,
                            natural_w,
                            natural_h,
                        },
                        style: placed.style,
                        node,
                        children: Vec::new(),
                    }),
                    PlacedKind::Atomic(mut boxed) => {
                        translate_box(&mut boxed, x, item_y);
                        boxes.push(boxed);
                    }
                }
            }
            y += line_h;
        }
        (boxes, y)
    }
}

fn translate_box(b: &mut LayoutBox, dx: i32, dy: i32) {
    b.x += dx;
    b.y += dy;
    for child in &mut b.children {
        translate_box(child, dx, dy);
    }
}

fn text_scale(style: &Style) -> i32 {
    style.text_scale()
}

fn text_width(text: &str, style: &Style) -> i32 {
    text.chars().count() as i32 * 8 * text_scale(style)
}

fn text_height(style: &Style) -> i32 {
    16 * text_scale(style)
}

fn border_widths(style: &Style) -> (i32, i32, i32, i32) {
    if style.border_style == BorderStyle::None {
        (0, 0, 0, 0)
    } else {
        (
            style.border_top.max(0),
            style.border_right.max(0),
            style.border_bottom.max(0),
            style.border_left.max(0),
        )
    }
}

impl<'a> Builder<'a> {
    fn layout_block(
        &self,
        node: usize,
        available_width: i32,
        parent_content_x: i32,
        cursor_y: i32,
        marker: Option<String>,
        forced_content_width: Option<i32>,
    ) -> LayoutBox {
        let style = self
            .styles
            .get(node)
            .cloned()
            .unwrap_or_else(Style::initial);
        if style.display == Display::None {
            return LayoutBox {
                x: parent_content_x,
                y: cursor_y,
                w: 0,
                h: 0,
                kind: BoxKind::Block,
                style,
                node: Some(node),
                children: Vec::new(),
            };
        }
        let (bt, br, bb, bl) = border_widths(&style);
        let pl = style.padding_left.max(0);
        let pr = style.padding_right.max(0);
        let pt = style.padding_top.max(0);
        let pb = style.padding_bottom.max(0);
        let ml = if style.margin_left_auto {
            0
        } else {
            style.margin_left
        };
        let mr = if style.margin_right_auto {
            0
        } else {
            style.margin_right
        };
        let mut content_w = if let Some(forced) = forced_content_width {
            forced.max(0)
        } else {
            match style.width {
                Size::Px(value) => value.max(0),
                Size::Percent(percent) => (available_width * percent / 100).max(0),
                Size::Auto => (available_width - ml - mr - pl - pr - bl - br).max(0),
            }
        };
        if let Some(max) = style.max_width {
            let max_px = match max {
                Size::Px(value) => value,
                Size::Percent(percent) => available_width * percent / 100,
                Size::Auto => i32::MAX,
            };
            if max_px >= 0 {
                content_w = content_w.min(max_px);
            }
        }
        let outer_w = content_w + pl + pr + bl + br;
        let offset_x = if forced_content_width.is_some() {
            0
        } else if style.margin_left_auto && style.margin_right_auto {
            ((available_width - outer_w) / 2).max(0)
        } else if style.margin_left_auto {
            (available_width - outer_w - mr).max(0)
        } else {
            ml
        };
        let x = parent_content_x + offset_x;
        let y = cursor_y + style.margin_top;
        let content_x = x + bl + pl;
        let content_y = y + bt + pt;
        let tag = self.doc.nodes[node].tag.as_str();

        if tag == "img" {
            let (img_w, img_h) = self.image_dimensions(node, &style, content_w.max(1));
            let box_w = img_w + pl + pr + bl + br;
            let box_h = img_h + pt + pb + bt + bb;
            let (src, alt, image) = self.image_data(node);
            let natural_w = image.as_ref().map(|i| i.width as i32).unwrap_or(0);
            let natural_h = image.as_ref().map(|i| i.height as i32).unwrap_or(0);
            return LayoutBox {
                x,
                y,
                w: box_w,
                h: box_h,
                kind: BoxKind::Image {
                    src,
                    alt,
                    image,
                    natural_w,
                    natural_h,
                },
                style,
                node: Some(node),
                children: Vec::new(),
            };
        }

        let mut children: Vec<LayoutBox> = Vec::new();
        let mut cursor = content_y;
        let mut content_h: i32;
        let mut float_left_w = 0i32;
        let mut float_left_bottom = content_y;
        let mut float_right_w = 0i32;
        let mut float_right_bottom = content_y;

        if tag == "hr" {
            content_h = 0;
        } else if tag == "table" {
            let (rows, table_h) = self.layout_table(node, content_x, content_y, content_w);
            children = rows;
            content_h = table_h;
        } else if tag == "ul" || tag == "ol" {
            let mut inline_items: Vec<InlineItem> = Vec::new();
            let mut counter = 1usize;
            for &child in &self.doc.nodes[node].children {
                let child_node = &self.doc.nodes[child];
                if !child_node.is_element {
                    self.flatten_inline(child, &style, content_w, &mut inline_items);
                    continue;
                }
                if child_node.tag == "li" {
                    if !inline_items.is_empty() {
                        let taken = core::mem::take(&mut inline_items);
                        let (boxes, height) =
                            self.layout_inline(taken, content_x, cursor, content_w, &style);
                        children.extend(boxes);
                        cursor += height;
                    }
                    let li_style = self
                        .styles
                        .get(child)
                        .cloned()
                        .unwrap_or_else(Style::initial);
                    if li_style.display == Display::None {
                        continue;
                    }
                    let marker_text = match li_style.list_style {
                        ListStyle::Disc => "*".to_string(),
                        ListStyle::Circle => "o".to_string(),
                        ListStyle::Square => "#".to_string(),
                        ListStyle::Decimal => format!("{}.", counter),
                        ListStyle::None => String::new(),
                    };
                    counter += 1;
                    let marker = if marker_text.is_empty() {
                        None
                    } else {
                        Some(marker_text)
                    };
                    let li_box = self.layout_block(
                        child,
                        content_w,
                        content_x,
                        cursor,
                        marker,
                        None,
                    );
                    cursor = li_box.y + li_box.h + li_box.style.margin_bottom;
                    children.push(li_box);
                } else if self.styles.get(child).map(|s| s.display) == Some(Display::Block) {
                    if !inline_items.is_empty() {
                        let taken = core::mem::take(&mut inline_items);
                        let (boxes, height) =
                            self.layout_inline(taken, content_x, cursor, content_w, &style);
                        children.extend(boxes);
                        cursor += height;
                    }
                    let child_box = self.layout_block(child, content_w, content_x, cursor, None, None);
                    cursor = child_box.y + child_box.h + child_box.style.margin_bottom;
                    children.push(child_box);
                } else {
                    self.flatten_inline(child, &style, content_w, &mut inline_items);
                }
            }
            if !inline_items.is_empty() {
                let taken = core::mem::take(&mut inline_items);
                let (boxes, height) =
                    self.layout_inline(taken, content_x, cursor, content_w, &style);
                children.extend(boxes);
                cursor += height;
            }
            content_h = (cursor - content_y).max(0);
        } else if matches!(style.display, Display::Flex | Display::Grid) {
            let items: Vec<usize> = self.doc.nodes[node].children.iter().copied()
                .filter(|&child| self.doc.nodes[child].is_element && self.styles.get(child).map(|s| s.display != Display::None).unwrap_or(true)).collect();
            let columns = if style.display == Display::Grid { style.grid_columns.max(1).min(items.len().max(1)) } else if style.flex_row { items.len().max(1) } else { 1 };
            let rows = (items.len() + columns - 1) / columns;
            let gap = style.gap.max(0);
            let cell_w = ((content_w - gap * (columns.saturating_sub(1) as i32)) / columns as i32).max(1);
            let mut row_heights = vec![0i32; rows];
            let mut boxes = Vec::new();
            for (i, child) in items.into_iter().enumerate() {
                let row = i / columns;
                let col = i % columns;
                let child_box = self.layout_block(child, cell_w, content_x + col as i32 * (cell_w + gap), content_y, None, Some(cell_w));
                row_heights[row] = row_heights[row].max(child_box.h);
                boxes.push((row, col, child_box));
            }
            let mut row_y = content_y;
            let mut row_offsets = vec![0i32; rows];
            for row in 0..rows { row_offsets[row] = row_y; row_y += row_heights[row] + gap; }
            for (row, col, mut child_box) in boxes {
                let dx = content_x + col as i32 * (cell_w + gap) - child_box.x;
                let dy = row_offsets[row] - child_box.y;
                translate_box(&mut child_box, dx, dy);
                children.push(child_box);
            }
            content_h = if rows == 0 { 0 } else { row_y - content_y - gap };
        } else {
            if let Some(marker_text) = marker {
                let marker_style = style.clone();
                let marker_w = text_width(&marker_text, &marker_style);
                let marker_h = marker_style.line_height_px().max(text_height(&marker_style));
                let marker_x = (content_x - marker_w - 4).max(0);
                children.push(LayoutBox {
                    x: marker_x,
                    y: content_y,
                    w: marker_w,
                    h: marker_h,
                    kind: BoxKind::ListMarker { text: marker_text },
                    style: marker_style,
                    node: Some(node),
                    children: Vec::new(),
                });
            }
            let mut inline_items: Vec<InlineItem> = Vec::new();
            for &child in &self.doc.nodes[node].children {
                let child_node = &self.doc.nodes[child];
                if !child_node.is_element {
                    self.flatten_inline(child, &style, content_w, &mut inline_items);
                    continue;
                }
                let child_style = self
                    .styles
                    .get(child)
                    .cloned()
                    .unwrap_or_else(Style::initial);
                if child_style.display == Display::None {
                    continue;
                }
                if cursor >= float_left_bottom {
                    float_left_w = 0;
                    float_left_bottom = content_y;
                }
                if cursor >= float_right_bottom {
                    float_right_w = 0;
                    float_right_bottom = content_y;
                }
                match child_style.clear {
                    Clear::Left | Clear::Both if cursor < float_left_bottom => {
                        cursor = float_left_bottom;
                        float_left_w = 0;
                    }
                    Clear::Right | Clear::Both if cursor < float_right_bottom => {
                        cursor = float_right_bottom;
                        float_right_w = 0;
                    }
                    Clear::Both => {
                        cursor = cursor.max(float_left_bottom).max(float_right_bottom);
                        float_left_w = 0;
                        float_right_w = 0;
                    }
                    _ => {}
                }
                if child_style.float != Float::None {
                    if !inline_items.is_empty() {
                        let taken = core::mem::take(&mut inline_items);
                        let avail = (content_w - float_left_w - float_right_w).max(1);
                        let (boxes, height) = self.layout_inline(
                            taken,
                            content_x + float_left_w,
                            cursor,
                            avail,
                            &style,
                        );
                        children.extend(boxes);
                        cursor += height;
                    }
                    let forced = if child_node.tag != "img" && matches!(child_style.width, Size::Auto) {
                        Some((content_w * 40 / 100).clamp(40, content_w.max(1)))
                    } else {
                        None
                    };
                    let mut boxed = self.layout_block(child, content_w, content_x, cursor, None, forced);
                    if child_style.float == Float::Right {
                        let target_x = content_x + content_w - boxed.w;
                        let shift = target_x - boxed.x;
                        translate_box(&mut boxed, shift, 0);
                    }
                    let outer_w = boxed.w
                        + boxed.style.margin_left.max(0)
                        + boxed.style.margin_right.max(0);
                    let bottom = boxed.y + boxed.h + boxed.style.margin_bottom;
                    if child_style.float == Float::Left {
                        float_left_w = float_left_w.max(outer_w);
                        float_left_bottom = float_left_bottom.max(bottom);
                    } else {
                        float_right_w = float_right_w.max(outer_w);
                        float_right_bottom = float_right_bottom.max(bottom);
                    }
                    children.push(boxed);
                    continue;
                }
                if child_node.tag == "br" {
                    inline_items.push(InlineItem::Break);
                    continue;
                }
                if cursor >= float_left_bottom {
                    float_left_w = 0;
                    float_left_bottom = content_y;
                }
                if cursor >= float_right_bottom {
                    float_right_w = 0;
                    float_right_bottom = content_y;
                }
                if child_style.display == Display::Block {
                    if !inline_items.is_empty() {
                        let taken = core::mem::take(&mut inline_items);
                        let avail = (content_w - float_left_w - float_right_w).max(1);
                        let (boxes, height) = self.layout_inline(
                            taken,
                            content_x + float_left_w,
                            cursor,
                            avail,
                            &style,
                        );
                        children.extend(boxes);
                        cursor += height;
                    }
                    if cursor >= float_left_bottom {
                        float_left_w = 0;
                        float_left_bottom = content_y;
                    }
                    if cursor >= float_right_bottom {
                        float_right_w = 0;
                        float_right_bottom = content_y;
                    }
                    let avail = (content_w - float_left_w - float_right_w).max(1);
                    let child_box =
                        self.layout_block(child, avail, content_x + float_left_w, cursor, None, None);
                    cursor = child_box.y + child_box.h + child_box.style.margin_bottom;
                    children.push(child_box);
                } else {
                    let avail = (content_w - float_left_w - float_right_w).max(1);
                    self.flatten_inline(child, &child_style, avail, &mut inline_items);
                }
            }
            if !inline_items.is_empty() {
                let taken = core::mem::take(&mut inline_items);
                let avail = (content_w - float_left_w - float_right_w).max(1);
                let (boxes, height) = self.layout_inline(
                    taken,
                    content_x + float_left_w,
                    cursor,
                    avail,
                    &style,
                );
                children.extend(boxes);
                cursor += height;
            }
            let float_extra = (float_left_bottom.max(float_right_bottom) - content_y).max(0);
            content_h = (cursor - content_y).max(0).max(float_extra);
        }

        if let Size::Px(value) = style.height {
            content_h = content_h.max(value.max(0));
        }
        let box_h = content_h + pt + pb + bt + bb;
        LayoutBox {
            x,
            y,
            w: outer_w,
            h: box_h,
            kind: if tag == "hr" {
                BoxKind::Hr
            } else {
                BoxKind::Block
            },
            style,
            node: Some(node),
            children,
        }
    }

    fn layout_inline(
        &self,
        items: Vec<InlineItem>,
        content_x: i32,
        content_y: i32,
        content_w: i32,
        block_style: &Style,
    ) -> (Vec<LayoutBox>, i32) {
        let mut flow = InlineFlow::new(content_w, block_style);
        for item in items {
            match item {
                InlineItem::Break => flow.finish_line(),
                InlineItem::Text { node, text, style } => {
                    if style.white_space == WhiteSpace::Pre {
                        let count = text.split('\n').count();
                        for (index, segment) in text.split('\n').enumerate() {
                            if !segment.is_empty() {
                                flow.place_preserved(node, segment, &style);
                            }
                            if index + 1 < count {
                                flow.finish_line();
                            }
                        }
                    } else {
                        let mut word = String::new();
                        let mut ended_space = false;
                        for ch in text.chars() {
                            if ch.is_whitespace() {
                                if !word.is_empty() {
                                    flow.place_word(node, &word, &style);
                                    word.clear();
                                }
                                flow.pending_space = true;
                                ended_space = true;
                            } else {
                                word.push(ch);
                                ended_space = false;
                            }
                        }
                        if !word.is_empty() {
                            flow.place_word(node, &word, &style);
                            flow.pending_space = false;
                        } else if ended_space {
                            flow.pending_space = true;
                        }
                    }
                }
                InlineItem::Image {
                    node,
                    src,
                    alt,
                    image,
                    width,
                    height,
                    style,
                } => flow.place_image(node, src, alt, image, width, height, &style),
                InlineItem::Atomic { boxed } => {
                    let style = boxed.style.clone();
                    flow.place_atomic(boxed, &style);
                }
            }
        }
        flow.finish(content_x, content_y)
    }

    fn flatten_inline(
        &self,
        node: usize,
        inherited: &Style,
        available_width: i32,
        items: &mut Vec<InlineItem>,
    ) {
        let Some(entry) = self.doc.nodes.get(node) else {
            return;
        };
        if !entry.is_element {
            items.push(InlineItem::Text {
                node: entry.parent,
                text: entry.text.clone(),
                style: inherited.clone(),
            });
            return;
        }
        let style = self
            .styles
            .get(node)
            .cloned()
            .unwrap_or_else(|| inherited.clone());
        if style.display == Display::None {
            return;
        }
        let tag = entry.tag.as_str();
        if tag == "br" {
            items.push(InlineItem::Break);
            return;
        }
        if tag == "img" {
            let (src, alt, image) = self.image_data(node);
            if let Some(img) = image {
                let (width, height) = self.image_dimensions(node, &style, available_width);
                items.push(InlineItem::Image {
                    node: Some(node),
                    src,
                    alt,
                    image: Some(img),
                    width,
                    height,
                    style,
                });
            } else {
                let text = if alt.is_empty() {
                    "[image]".to_string()
                } else {
                    alt
                };
                items.push(InlineItem::Text {
                    node: Some(node),
                    text,
                    style,
                });
            }
            return;
        }
        if style.display == Display::InlineBlock || style.display == Display::Block {
            let content_w = match style.width {
                Size::Px(value) => value.max(0),
                Size::Percent(percent) => (available_width * percent / 100).max(0),
                Size::Auto => {
                    let text = self.doc.text_content(node);
                    let chars = text.chars().count() as i32;
                    let intrinsic = chars * 8 * text_scale(&style)
                        + style.padding_left.max(0)
                        + style.padding_right.max(0)
                        + style.border_left.max(0)
                        + style.border_right.max(0);
                    intrinsic.clamp(16, available_width.max(16))
                }
            };
            let boxed = self.layout_block(node, available_width, 0, 0, None, Some(content_w));
            items.push(InlineItem::Atomic { boxed });
            return;
        }
        if tag == "a" {
            for &child in &entry.children {
                self.flatten_inline(child, &style, available_width, items);
            }
            if self
                .doc
                .attr(node, "href")
                .map(|href| !href.trim().is_empty())
                .unwrap_or(false)
            {
                let mut marker_style = style.clone();
                marker_style.color = 0xff66_6666;
                marker_style.underline = false;
                marker_style.bold = false;
                marker_style.italic = false;
                items.push(InlineItem::Text {
                    node: Some(node),
                    text: " [link]".to_string(),
                    style: marker_style,
                });
            }
            return;
        }
        for &child in &entry.children {
            self.flatten_inline(child, &style, available_width, items);
        }
    }

    fn image_data(&self, node: usize) -> (String, String, Option<Image>) {
        let src = self
            .doc
            .attr(node, "src")
            .unwrap_or("")
            .trim()
            .to_string();
        let alt = self
            .doc
            .attr(node, "alt")
            .unwrap_or("")
            .trim()
            .to_string();
        let image = self
            .images
            .iter()
            .find(|(key, _)| key == &src)
            .map(|(_, image)| image.clone());
        (src, alt, image)
    }

    fn image_dimensions(&self, node: usize, style: &Style, available_width: i32) -> (i32, i32) {
        let (_, _, image) = self.image_data(node);
        let Some(image) = image else {
            return (0, 0);
        };
        let natural_w = image.width as i32;
        let natural_h = image.height as i32;
        let attr_w = self
            .doc
            .attr(node, "width")
            .and_then(parse_attr_px);
        let attr_h = self
            .doc
            .attr(node, "height")
            .and_then(parse_attr_px);
        let css_w = match style.width {
            Size::Px(value) => Some(value.max(0)),
            Size::Percent(percent) => Some((available_width * percent / 100).max(0)),
            Size::Auto => None,
        };
        let mut width = attr_w.or(css_w).unwrap_or(natural_w);
        let mut height = attr_h.unwrap_or(natural_h);
        if attr_w.is_some() && attr_h.is_none() && natural_w > 0 {
            height = natural_h * width / natural_w;
        } else if attr_h.is_some() && attr_w.is_none() && css_w.is_none() && natural_h > 0 {
            width = natural_w * height / natural_h;
        }
        if let Some(max) = style.max_width {
            let max_px = match max {
                Size::Px(value) => value,
                Size::Percent(percent) => available_width * percent / 100,
                Size::Auto => i32::MAX,
            };
            if max_px > 0 && width > max_px {
                if natural_w > 0 {
                    height = height * max_px / width;
                }
                width = max_px;
            }
        }
        if width > available_width && width > 0 {
            if natural_w > 0 {
                height = height * available_width / width;
            }
            width = available_width;
        }
        (width.max(1), height.max(1))
    }

    fn collect_rows(&self, node: usize) -> Vec<usize> {
        let mut rows = Vec::new();
        for &child in &self.doc.nodes[node].children {
            let entry = &self.doc.nodes[child];
            if !entry.is_element {
                continue;
            }
            if entry.tag == "tr" {
                rows.push(child);
            } else if matches!(entry.tag.as_str(), "thead" | "tbody" | "tfoot") {
                rows.extend(self.collect_rows(child));
            }
        }
        rows
    }

    fn collect_cells(&self, row: usize) -> Vec<usize> {
        let mut cells = Vec::new();
        for &child in &self.doc.nodes[row].children {
            let entry = &self.doc.nodes[child];
            if entry.is_element && (entry.tag == "td" || entry.tag == "th") {
                cells.push(child);
            }
        }
        cells
    }

    fn layout_table(
        &self,
        node: usize,
        content_x: i32,
        content_y: i32,
        content_w: i32,
    ) -> (Vec<LayoutBox>, i32) {
        let row_nodes = self.collect_rows(node);
        let mut rows: Vec<(usize, Vec<usize>)> = Vec::new();
        if row_nodes.is_empty() {
            let direct = self.collect_cells(node);
            if !direct.is_empty() {
                rows.push((node, direct));
            }
        } else {
            for row in row_nodes {
                let cells = self.collect_cells(row);
                if !cells.is_empty() {
                    rows.push((row, cells));
                }
            }
        }
        if rows.is_empty() {
            return (Vec::new(), 0);
        }
        let max_cols = rows.iter().map(|(_, cells)| cells.len()).max().unwrap_or(0);
        let mut widths = vec![0i32; max_cols];
        let mut specified = vec![false; max_cols];
        for (_, cells) in &rows {
            for (col, &cell) in cells.iter().enumerate() {
                let style = self
                    .styles
                    .get(cell)
                    .cloned()
                    .unwrap_or_else(Style::initial);
                let width = match style.width {
                    Size::Px(value) => Some(value.max(0)),
                    Size::Percent(percent) => Some((content_w * percent / 100).max(0)),
                    Size::Auto => None,
                };
                if let Some(width) = width {
                    widths[col] = widths[col].max(width);
                    specified[col] = true;
                }
            }
        }
        let used: i32 = widths.iter().sum();
        let unspecified = specified.iter().filter(|flag| !**flag).count();
        if unspecified > 0 {
            let share = ((content_w - used).max(0) / unspecified as i32).max(1);
            for col in 0..max_cols {
                if !specified[col] {
                    widths[col] = share;
                }
            }
        }
        let total: i32 = widths.iter().sum();
        if total > content_w && total > 0 && content_w > 0 {
            for width in &mut widths {
                *width = ((*width * content_w) / total).max(1);
            }
        }
        let mut row_boxes = Vec::new();
        let mut cursor = content_y;
        for (row_node, cells) in rows {
            let row_style = self
                .styles
                .get(row_node)
                .cloned()
                .unwrap_or_else(Style::initial);
            let row_y = cursor;
            let mut row_height = 0i32;
            let mut col_x = content_x;
            let mut cell_boxes = Vec::new();
            for (col, &cell) in cells.iter().enumerate() {
                let col_w = widths.get(col).copied().unwrap_or(1).max(1);
                let cell_style = self
                    .styles
                    .get(cell)
                    .cloned()
                    .unwrap_or_else(Style::initial);
                let (_, br, _, bl) = border_widths(&cell_style);
                let pl = cell_style.padding_left.max(0);
                let pr = cell_style.padding_right.max(0);
                let cell_content_w = (col_w - pl - pr - bl - br).max(0);
                let cell_box = self.layout_block(
                    cell,
                    cell_content_w,
                    col_x,
                    row_y,
                    None,
                    Some(cell_content_w),
                );
                row_height = row_height.max(
                    cell_box.y + cell_box.h + cell_box.style.margin_bottom - row_y,
                );
                cell_boxes.push(cell_box);
                col_x += col_w;
            }
            let row_box = LayoutBox {
                x: content_x,
                y: row_y,
                w: content_w,
                h: row_height.max(1),
                kind: BoxKind::TableRow,
                style: row_style,
                node: Some(row_node),
                children: cell_boxes,
            };
            row_boxes.push(row_box);
            cursor += row_height.max(1);
        }
        (row_boxes, (cursor - content_y).max(0))
    }
}

fn parse_attr_px(value: &str) -> Option<i32> {
    let value = value.trim();
    let digits = value
        .strip_suffix("px")
        .or_else(|| value.strip_suffix("PX"))
        .unwrap_or(value)
        .trim();
    digits.parse::<i32>().ok().filter(|n| *n > 0)
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn fill_clipped(surface: &mut Surface, rect: Rect, color: u32, clip: Rect) {
    let target = rect.intersect(&clip);
    if !target.is_empty() {
        surface.fill_rect(target, color);
    }
}

fn paint_box(
    surface: &mut Surface,
    b: &LayoutBox,
    origin_x: i32,
    origin_y: i32,
    clip: Rect,
    images: &[(String, Image)],
) {
    let bx = origin_x + b.x;
    let by = origin_y + b.y;
    if b.w <= 0 || b.h <= 0 {
        return;
    }
    let box_rect = Rect::new(bx, by, b.w, b.h);
    let content_clip = if b.style.overflow_hidden {
        clip.intersect(&box_rect)
    } else {
        clip
    };
    if let Some(background) = b.style.background {
        fill_clipped(surface, box_rect, background, clip);
    }
    if let Some(url) = &b.style.background_image {
        if let Some((_, image)) = images.iter().find(|(key, _)| key == url) {
            draw_image(surface, image, bx, by, b.w, b.h, content_clip);
        }
    }
    let (bt, br, bb, bl) = border_widths(&b.style);
    if bt > 0 {
        fill_clipped(
            surface,
            Rect::new(bx, by, b.w, bt),
            b.style.border_color,
            clip,
        );
    }
    if bb > 0 {
        fill_clipped(
            surface,
            Rect::new(bx, by + b.h - bb, b.w, bb),
            b.style.border_color,
            clip,
        );
    }
    if bl > 0 {
        fill_clipped(
            surface,
            Rect::new(bx, by, bl, b.h),
            b.style.border_color,
            clip,
        );
    }
    if br > 0 {
        fill_clipped(
            surface,
            Rect::new(bx + b.w - br, by, br, b.h),
            b.style.border_color,
            clip,
        );
    }
    match &b.kind {
        BoxKind::Text {
            text,
            scale,
            bold,
            italic,
            underline,
        } => draw_text(
            surface,
            bx,
            by,
            text,
            b.style.color,
            *scale,
            *bold,
            *italic,
            *underline,
            content_clip,
        ),
        BoxKind::Image { image, alt, .. } => {
            if let Some(image) = image {
                draw_image(surface, image, bx, by, b.w, b.h, content_clip);
            } else if !alt.is_empty() {
                draw_text(
                    surface,
                    bx,
                    by,
                    alt,
                    b.style.color,
                    b.style.text_scale(),
                    b.style.bold,
                    b.style.italic,
                    false,
                    content_clip,
                );
            }
        }
        BoxKind::ListMarker { text } => draw_text(
            surface,
            bx,
            by,
            text,
            b.style.color,
            b.style.text_scale(),
            b.style.bold,
            b.style.italic,
            false,
            content_clip,
        ),
        BoxKind::Block | BoxKind::Inline | BoxKind::Hr | BoxKind::TableRow | BoxKind::TableCell => {}
    }
    for child in &b.children {
        paint_box(surface, child, origin_x, origin_y, content_clip, images);
    }
}

fn draw_text(
    surface: &mut Surface,
    x: i32,
    y: i32,
    text: &str,
    color: u32,
    scale: i32,
    bold: bool,
    italic: bool,
    underline: bool,
    clip: Rect,
) {
    let scale = scale.max(1);
    let mut cursor_x = x;
    for ch in text.chars() {
        let byte = if ch.is_ascii() { ch as u8 } else { b'?' };
        let glyph = font8x16::glyph(byte);
        let italic_shift = if italic { ((15 - 0) / 4) * scale } else { 0 };
        for row in 0..16 {
            let bits = glyph[row as usize];
            if bits == 0 {
                continue;
            }
            let row_shift = if italic {
                ((15 - row as i32) / 4) * scale
            } else {
                italic_shift
            };
            for col in 0..8 {
                if bits & (0x80 >> col) == 0 {
                    continue;
                }
                for sy in 0..scale {
                    for sx in 0..scale {
                        let px = cursor_x + col * scale + sx + row_shift;
                        let py = y + row as i32 * scale + sy;
                        if px >= clip.x && px < clip.right() && py >= clip.y && py < clip.bottom()
                        {
                            surface.put(px, py, color);
                            if bold {
                                let bx = px + 1;
                                if bx < clip.right() {
                                    surface.put(bx, py, color);
                                }
                            }
                        }
                    }
                }
            }
        }
        cursor_x += 8 * scale;
    }
    if underline {
        let width = text.chars().count() as i32 * 8 * scale;
        let uy = y + 16 * scale + 1;
        fill_clipped(
            surface,
            Rect::new(x, uy, width, scale.max(1)),
            color,
            clip,
        );
    }
}

fn draw_image(
    surface: &mut Surface,
    image: &Image,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    clip: Rect,
) {
    if width <= 0 || height <= 0 || image.width == 0 || image.height == 0 {
        return;
    }
    let iw = image.width as i64;
    let ih = image.height as i64;
    let bw = width as i64;
    let bh = height as i64;
    let (scaled_w, scaled_h, crop_x, crop_y) = if iw * bh >= ih * bw {
        let scaled_h = bh;
        let scaled_w = (iw * bh / ih).max(1);
        (scaled_w, scaled_h, (scaled_w - bw) / 2, 0)
    } else {
        let scaled_w = bw;
        let scaled_h = (ih * bw / iw).max(1);
        (scaled_w, scaled_h, 0, (scaled_h - bh) / 2)
    };
    for dy in 0..height {
        let py = y + dy;
        if py < clip.y || py >= clip.bottom() {
            continue;
        }
        for dx in 0..width {
            let px = x + dx;
            if px < clip.x || px >= clip.right() {
                continue;
            }
            let sx = ((dx as i64 + crop_x) * iw / scaled_w) as u32;
            let sy = ((dy as i64 + crop_y) * ih / scaled_h) as u32;
            if sx >= image.width || sy >= image.height {
                continue;
            }
            let pixel = image.pixels[(sy * image.width + sx) as usize];
            let alpha = (pixel >> 24) & 0xff;
            if alpha == 0 {
                continue;
            }
            if alpha == 255 {
                surface.put(px, py, pixel);
            } else {
                let destination = surface.pixel(px, py);
                surface.put(px, py, blend_pixel(destination, pixel));
            }
        }
    }
}

fn blend_pixel(destination: u32, source: u32) -> u32 {
    let sa = (source >> 24) & 0xff;
    let inv = 255 - sa;
    let blend = |shift: u32| -> u32 {
        let s = (source >> shift) & 0xff;
        let d = (destination >> shift) & 0xff;
        (s * sa + d * inv) / 255
    };
    (0xff << 24) | (blend(16) << 16) | (blend(8) << 8) | blend(0)
}
