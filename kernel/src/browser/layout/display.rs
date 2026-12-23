//! From laid out boxes to drawing commands in stacking order.

use super::super::css::{Border, BorderStyle, Paint, Position, Shadow, Size, Style};
use super::super::face::{Font, PX};
use super::super::image::Image;
use super::inline::Piece;
use super::{holds, Control, Engine, Kind, Layout};
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// `(x, y, width, height)` on the page in layout units.
pub type Area = (i32, i32, i32, i32);

#[derive(Clone, Debug)]
pub enum Command {
    Fill { radii: [i32; 4], color: u32 },
    Border { radii: [i32; 4], borders: [Border; 4] },
    Gradient { radii: [i32; 4], paint: Paint, /// Tile the gradient is drawn in.
        tile: Area, repeat: (bool, bool) },
    /// `whole` also paints what the box itself would hide.
    Shadow { radii: [i32; 4], shadow: Shadow, whole: bool },
    /// The rectangle starts at the pen position; its top is the baseline.
    Text { text: String, font: Font, color: u32, space: i32 },
    Image { source: String, radii: [i32; 4], tile: Area, repeat: (bool, bool) },
    Picture(Rc<Image>),
    Video(usize),
    Check(u32),
    Arrow(u32),
}

#[derive(Clone, Debug)]
pub struct Draw { pub what: Command, pub area: Area, pub clip: u32, pub anchor: u32, /// 0..=256.
    pub alpha: i32 }

/// Clips form a tree; number 0 is the whole page.
#[derive(Clone, Copy, Debug)]
pub struct Clip { pub area: Area, pub radii: [i32; 4], pub anchor: u32, pub parent: u32 }

/// What a command moves with. Number 0 is the page itself.
#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    Page,
    /// Stays in the window.
    Fixed,
    /// Moves with `parent` but not above `top` of the window until `limit` more.
    Sticky { parent: u32, y: i32, top: i32, limit: i32 },
    /// Content of a box that scrolls by itself.
    Inner { parent: u32, node: usize, area: Area, extent: (i32, i32) },
}

#[derive(Clone, Copy, Debug)]
pub struct Hit { pub node: usize, pub rect: Area, pub clip: u32, pub anchor: u32 }

#[derive(Clone, Copy)]
struct State { clip: u32, anchor: u32, /// The same for absolute boxes, which skip clips below their holder.
    hold: (u32, u32), alpha: i32 }

struct Later { id: usize, x: i32, y: i32, state: State, z: i32 }

fn radii(style: &Style, w: i32, h: i32) -> [i32; 4] {
    let mut out = style.radius.map(|radius| radius.resolve(w.min(h)).max(0));
    for (a, b, room) in [(0, 1, w), (3, 2, w), (0, 3, h), (1, 2, h)] {
        let sum = out[a] + out[b];
        if sum > room && sum > 0 { for corner in &mut out { *corner = (*corner as i64 * room as i64 / sum as i64) as i32; } }
    }
    out
}

impl Engine<'_> {
    pub(super) fn paint(&mut self, root: usize) -> Layout {
        let mut out = Layout {
            width: self.media.width, height: 0, draws: Vec::new(), clips: Vec::new(), anchors: Vec::new(), hits: Vec::new(), canvas: 0xFFFF_FFFF, wanted: core::mem::take(&mut self.wanted),
        };
        let everything = (0, 0, i32::MAX / 2, i32::MAX / 2);
        out.clips.push(Clip { area: everything, radii: [0; 4], anchor: 0, parent: 0 });
        out.anchors.push(Anchor::Page);
        out.anchors.push(Anchor::Fixed);
        // The background of the root element or the body covers the window.
        let doc = self.input.doc;
        let find = |tag: &str| self.b.iter().position(|bx| bx.node.is_some_and(|node| doc.nodes[node].tag == tag) && bx.kind != Kind::Inline);
        let shown = |id: &usize| self.b[*id].style.background >> 24 != 0 || !self.b[*id].style.layers.is_empty();
        if let Some(id) = find("html").filter(shown).or(find("body").filter(shown)) {
            let mut style = (*self.b[id].style).clone();
            if style.background >> 24 != 0 { out.canvas = super::super::css::mix(0xFFFF_FFFF, style.background | 0xFF00_0000, (style.background >> 24) as i32 * 1000 / 255); }
            style.background = 0;
            let layers = core::mem::take(&mut style.layers);
            self.b[id].style = Rc::new(style);
            let area = (0, 0, self.media.width * PX, self.b[root].h.max(self.media.height * PX));
            self.layers(&layers, area, [0; 4], State { clip: 0, anchor: 0, hold: (0, 0), alpha: 256 }, &mut out);
        }
        self.context(root, 0, 0, State { clip: 0, anchor: 0, hold: (0, 0), alpha: 256 }, &mut out);
        // The page ends where the last visible thing ends.
        let clips = &out.clips;
        let bottom = out.hits.iter().filter(|hit| hit.anchor == 0 && hit.clip == 0).map(|hit| hit.rect.1 + hit.rect.3)
            .chain(clips.iter().skip(1).filter(|clip| clip.parent == 0 && clip.anchor == 0).map(|clip| clip.area.1 + clip.area.3)).max().unwrap_or(0);
        let fixed = self.b.iter().any(|bx| bx.node.is_some_and(|node| matches!(doc.nodes[node].tag.as_str(), "html" | "body")) && bx.style.hide_y && bx.h <= self.media.height * PX && bx.style.height.resolve(Some(1)).is_some());
        let end = if fixed { self.media.height * PX } else { bottom.max(self.b[root].h) };
        out.height = (end + PX - 1) / PX;
        out
    }

    /// A stacking context: background, what is behind, content, what is in front.
    fn context(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout) {
        let mut later: Vec<Later> = Vec::new();
        self.decorate(id, x, y, state, out);
        let (draws, hits) = (out.draws.len(), out.hits.len());
        self.content(id, x, y, state, out, &mut later);
        later.sort_by_key(|entry| entry.z);
        let front = later.iter().position(|entry| entry.z >= 0).unwrap_or(later.len());
        if front > 0 {
            let (draws, hits) = (out.draws.split_off(draws), out.hits.split_off(hits));
            for entry in &later[..front] { self.context(entry.id, entry.x, entry.y, entry.state, out); }
            out.draws.extend(draws);
            out.hits.extend(hits);
        }
        for entry in &later[front..] { self.context(entry.id, entry.x, entry.y, entry.state, out); }
    }

    /// Paint `id` now, or put it off when it has a layer of its own.
    fn visit(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout, later: &mut Vec<Later>) {
        let bx = &self.b[id];
        let style = &bx.style;
        if style.opacity == 0 || style.scale == 0 { return; }
        let (x, y) = (x + bx.x, y + bx.y);
        let mut state = state;
        state.alpha = state.alpha * style.opacity / 256;
        if style.out_of_flow() { (state.clip, state.anchor) = state.hold; }
        if style.position == Position::Fixed {
            // A fixed box is on the page at scroll position zero.
            (state.clip, state.anchor, state.hold) = (0, 1, (0, 1));
        }
        if style.position == Position::Sticky {
            if let Some(top) = style.inset[0].resolve(Some(self.media.height * PX)) {
                let up = &self.b[self.origin(id)];
                let limit = (up.h - (bx.y + bx.h)).max(0);
                out.anchors.push(Anchor::Sticky { parent: state.anchor, y, top, limit });
                state.anchor = out.anchors.len() as u32 - 1;
            }
        }
        if style.positioned() || style.opacity < 256 || style.z_index.is_some() || holds(style) {
            later.push(Later { id, x, y, state, z: style.z_index.unwrap_or(0) });
        } else {
            self.decorate(id, x, y, state, out);
            self.content(id, x, y, state, out, later);
        }
    }

    /// Children and lines of a box at `x`, `y`.
    fn content(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout, later: &mut Vec<Later>) {
        let bx = &self.b[id];
        let mut state = state;
        if holds(&bx.style) { state.hold = (state.clip, state.anchor); }
        let page = bx.node.is_some_and(|node| matches!(self.input.doc.nodes[node].tag.as_str(), "html" | "body"));
        if (bx.style.hide_x || bx.style.hide_y) && !page {
            let edge = |side: usize| bx.style.border_width(side);
            let area = (x + edge(3), y + edge(0), bx.w - edge(1) - edge(3), bx.h - edge(0) - edge(2));
            let mut corners = radii(&bx.style, bx.w, bx.h);
            for corner in &mut corners { *corner = (*corner - edge(0)).max(0); }
            // `overflow-y: visible` with a hidden x axis still clips both ways.
            out.clips.push(Clip { area, radii: corners, anchor: state.anchor, parent: state.clip });
            state.clip = out.clips.len() as u32 - 1;
            let extent = self.extent(id);
            let extent = (extent.0 - edge(3), extent.1 - edge(0));
            if let Some(node) = bx.node.filter(|_| bx.style.scrolls && (extent.0 > area.2 + PX || extent.1 > area.3 + PX)) {
                out.anchors.push(Anchor::Inner { parent: state.anchor, node, area, extent });
                state.anchor = out.anchors.len() as u32 - 1;
            }
            if holds(&bx.style) { state.hold = (state.clip, state.anchor); }
        }
        if let Some(marker) = &bx.marker { self.marker(id, marker, x, y, state, out); }
        let mut floats = Vec::new();
        self.children(id, x, y, state, out, later, &mut floats, !bx.lines.is_empty());
        for kid in floats { self.visit(kid, x, y, state, out, later); }
        self.lines(id, x, y, state, out, later);
        self.control(id, x, y, state, out);
    }

    #[allow(clippy::too_many_arguments)]
    fn children(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout, later: &mut Vec<Later>, floats: &mut Vec<usize>, lines: bool) {
        for kid in &self.b[id].kids {
            let style = &self.b[*kid].style;
            if style.float != super::Float::None { floats.push(*kid); }
            else if style.out_of_flow() { self.visit(*kid, x, y, state, out, later); }
            else if !lines { self.visit(*kid, x, y, state, out, later); }
            // Lines paint themselves; only what left them is still to do.
            else if self.b[*kid].kind == Kind::Inline {
                let mut state = state;
                if holds(style) { state.hold = (state.clip, state.anchor); }
                self.children(*kid, x, y, state, out, later, floats, true);
            }
        }
    }

    /// Right and bottom edge of everything inside, from the border box.
    fn extent(&self, id: usize) -> (i32, i32) {
        let bx = &self.b[id];
        let mut out = bx.extent;
        for line in &bx.lines { for piece in &line.pieces { out.0 = out.0.max(piece.x + piece.w); } }
        out.1 += bx.style.padding[2].resolve(bx.w);
        for kid in &bx.kids {
            let kid = &self.b[*kid];
            if matches!(kid.kind, Kind::Text | Kind::Break) || kid.style.position == Position::Fixed { continue; }
            out = (out.0.max(kid.x + kid.w), out.1.max(kid.y + kid.h));
        }
        out
    }

    fn put(&self, out: &mut Layout, what: Command, area: Area, state: State) {
        if area.2 > 0 && area.3 > 0 || matches!(what, Command::Text { .. }) { out.draws.push(Draw { what, area, clip: state.clip, anchor: state.anchor, alpha: state.alpha }); }
    }

    /// Everything a box draws itself: shadow, background, border, outline.
    fn decorate(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout) {
        let bx = &self.b[id];
        let area = (x, y, bx.w, bx.h);
        if let Some(node) = bx.node { out.hits.push(Hit { node, rect: area, clip: state.clip, anchor: state.anchor }); }
        if !bx.style.visible { return; }
        self.frame_of(&bx.style.clone(), area, [true; 4], state, out);
        let content = {
            let style = &bx.style;
            let side = |side: usize| style.border_width(side) + style.padding[side].resolve(bx.w);
            (x + side(3), y + side(0), bx.w - side(1) - side(3), bx.h - side(0) - side(2))
        };
        match &bx.kind {
            Kind::Image(source) => if let Some(image) = self.input.images.get(source) {
                let (iw, ih) = (image.width as i64, image.height as i64);
                let (w, h) = (content.2 as i64, content.3 as i64);
                if iw == 0 || ih == 0 || w <= 0 || h <= 0 { return; }
                use super::super::css::ObjectFit::*;
                let wide = |h: i64| (h * iw / ih, h);
                let tall = |w: i64| (w, w * ih / iw);
                let natural = (iw * PX as i64, ih * PX as i64);
                let contain = if w * ih <= h * iw { tall(w) } else { wide(h) };
                let (tw, th) = match bx.style.object_fit { Fill => (w, h), Contain => contain, Cover => if w * ih >= h * iw { tall(w) } else { wide(h) }, None => natural, ScaleDown => if natural.0 <= contain.0 { natural } else { contain } };
                let tile = (content.0 + (w - tw) as i32 / 2, content.1 + (h - th) as i32 / 2, tw as i32, th as i32);
                let edge = bx.style.border_width(0) + bx.style.padding[0].resolve(bx.w);
                let corners = radii(&bx.style, bx.w, bx.h).map(|radius| (radius - edge).max(0));
                self.put(out, Command::Image { source: source.clone(), radii: corners, tile, repeat: (false, false) }, content, state);
            },
            Kind::Svg => if let Some(node) = bx.node {
                let (w, h) = ((content.2 + PX / 2) / PX, (content.3 + PX / 2) / PX);
                let key = (node, w, h, bx.style.color);
                let known = self.input.pictures.borrow().get(&key).cloned();
                let image = known.or_else(|| {
                    let image = Rc::new(super::super::svg::render(self.input.doc, node, &self.styles, w, h)?);
                    self.input.pictures.borrow_mut().insert(key, image.clone());
                    Some(image)
                });
                if let Some(image) = image {
                    let place = (content.0 / PX * PX, content.1 / PX * PX, w * PX, h * PX);
                    self.put(out, Command::Picture(image), place, state);
                }
            },
            Kind::Video => if let Some(node) = bx.node { self.put(out, Command::Video(node), content, state); },
            _ => {}
        }
    }

    /// Shadow, background and border of a rectangle. `sides` are the borders
    /// this part has: an inline box over two lines is open in the middle.
    fn frame_of(&self, style: &Style, area: Area, sides: [bool; 4], state: State, out: &mut Layout) {
        let mut corners = radii(style, area.2, area.3);
        if !sides[3] { corners[0] = 0; corners[3] = 0; }
        if !sides[1] { corners[1] = 0; corners[2] = 0; }
        for shadow in style.shadows.iter().rev().filter(|shadow| !shadow.inset) { self.put(out, Command::Shadow { radii: corners, shadow: *shadow, whole: false }, area, state); }
        if style.blur > 0 {
            let shadow = Shadow { x: 0, y: 0, blur: style.blur * 2, spread: 0, color: style.background, inset: false };
            if style.background >> 24 != 0 { self.put(out, Command::Shadow { radii: corners, shadow, whole: true }, area, state); }
            return;
        }
        if style.background >> 24 != 0 { self.put(out, Command::Fill { radii: corners, color: style.background }, area, state); }
        self.layers(&style.layers, area, corners, state, out);
        for shadow in style.shadows.iter().rev().filter(|shadow| shadow.inset) { self.put(out, Command::Shadow { radii: corners, shadow: *shadow, whole: false }, area, state); }
        let mut borders = style.border;
        for (border, side) in borders.iter_mut().zip(sides) {
            if !side || border.style == BorderStyle::None { *border = Border { width: 0, ..*border }; }
            border.color = Some(border.color.unwrap_or(style.color));
        }
        if borders.iter().any(|border| border.width > 0 && border.color.unwrap_or(0) >> 24 != 0) { self.put(out, Command::Border { radii: corners, borders }, area, state); }
        if style.outline.used() > 0 {
            let width = style.outline.used();
            let border = Border { color: Some(style.outline.color.unwrap_or(style.color)), ..style.outline };
            let corners = corners.map(|radius| if radius > 0 { radius + width } else { 0 });
            self.put(out, Command::Border { radii: corners, borders: [border; 4] }, (area.0 - width, area.1 - width, area.2 + 2 * width, area.3 + 2 * width), state);
        }
    }

    fn layers(&self, layers: &[super::super::css::Layer], area: Area, corners: [i32; 4], state: State, out: &mut Layout) {
        use super::super::css::BackgroundSize;
        for layer in layers.iter().rev() {
            let (w, h) = (area.2, area.3);
            let natural = match &layer.paint { Paint::Url(url) => match self.input.images.get(url) { Some(image) => Some((image.width as i32 * PX, image.height as i32 * PX)), None => { out.wanted.insert(url.to_string()); continue } }, _ => None };
            let (nw, nh) = natural.unwrap_or((w, h));
            if nw <= 0 || nh <= 0 || w <= 0 || h <= 0 { continue; }
            let by_width = |width: i32| (width, if natural.is_some() { (width as i64 * nh as i64 / nw as i64) as i32 } else { h });
            let by_height = |height: i32| (if natural.is_some() { (height as i64 * nw as i64 / nh as i64) as i32 } else { w }, height);
            let covers = w as i64 * nh as i64 >= h as i64 * nw as i64;
            let (tw, th) = match layer.size {
                BackgroundSize::Auto | BackgroundSize::Size(Size::Auto, Size::Auto) => (nw, nh),
                BackgroundSize::Cover => if covers { by_width(w) } else { by_height(h) },
                BackgroundSize::Contain => if covers { by_height(h) } else { by_width(w) },
                BackgroundSize::Size(a, b) => match (a.resolve(Some(w)), b.resolve(Some(h))) {
                    (Some(a), Some(b)) => (a, b), (Some(a), None) => by_width(a), (None, Some(b)) => by_height(b), (None, None) => (nw, nh) },
            };
            if tw < PX || th < PX { continue; }
            let tile = (area.0 + layer.x.resolve(w - tw), area.1 + layer.y.resolve(h - th), tw, th);
            let repeat = (layer.repeat_x, layer.repeat_y);
            let what = match &layer.paint {
                Paint::Url(source) => Command::Image { source: source.clone(), radii: corners, tile, repeat },
                paint => Command::Gradient { radii: corners, paint: paint.clone(), tile, repeat },
            };
            self.put(out, what, area, state);
        }
    }

    fn marker(&self, id: usize, marker: &str, x: i32, y: i32, state: State, out: &mut Layout) {
        let style = &self.b[id].style;
        if !style.visible { return; }
        let font = style.font();
        let fonts = self.input.fonts;
        let baseline = self.b[id].baseline.map_or(fonts.extent(&font).0, |(first, _)| first);
        if !marker.ends_with('.') {
            // Bullets are shapes, so they look the same in every face.
            let size = (style.font_size * 5 / 16 / PX).max(4) * PX;
            let area = ((x - size - style.font_size / 2) / PX * PX, (y + baseline - style.font_size * 5 / 16 - size / 2) / PX * PX, size, size);
            let radius = [size / 2; 4];
            let what = match style.list_style {
                super::ListStyle::Circle => Command::Border { radii: radius, borders: [Border { width: PX, style: BorderStyle::Solid, color: Some(style.color) }; 4] },
                super::ListStyle::Square => Command::Fill { radii: [0; 4], color: style.color },
                _ => Command::Fill { radii: radius, color: style.color },
            };
            self.put(out, what, area, state);
            return;
        }
        let gap = fonts.advance(&font, ' ');
        let place = (x - fonts.width(&font, marker) - gap, y + baseline, 0, 0);
        self.put(out, Command::Text { text: marker.to_string(), font, color: style.color, space: 0 }, place, state);
    }

    fn lines(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout, later: &mut Vec<Later>) {
        let bx = &self.b[id];
        let fonts = self.input.fonts;
        let cut = bx.style.ellipsis && bx.style.hide_x;
        let edge = x + bx.w - bx.style.border_width(1) - bx.style.padding[1].resolve(bx.w);
        for line in &bx.lines {
            let over = cut && line.pieces.iter().any(|piece| x + piece.x + piece.w > edge + PX);
            let mut done = false;
            for piece in &line.pieces {
                let kid = &self.b[piece.id];
                let style = &kid.style;
                let (px, py) = (x + piece.x, y + piece.y);
                match piece.what {
                    Piece::Atomic => { if !(over && px >= edge) { self.visit(piece.id, x, y, state, out, later); } }
                    Piece::Frame(starts, ends) => {
                        let area = (px, py, piece.w, piece.h);
                        if let Some(node) = kid.node { out.hits.push(Hit { node, rect: area, clip: state.clip, anchor: state.anchor }); }
                        if style.visible { self.frame_of(style, area, [true, ends, true, starts], state, out); }
                    }
                    Piece::Text(start, end) => {
                        if done || !style.visible { continue; }
                        let font = style.font();
                        let (up, down) = fonts.extent(&font);
                        let mut text = bx.line_text.get(start..end).unwrap_or("").to_string();
                        let mut width = piece.w;
                        if over && px + width > edge {
                            let dots = fonts.advance(&font, '\u{2026}');
                            while !text.is_empty() && px + fonts.width(&font, &text) + dots > edge { text.pop(); }
                            text = text.trim_end().to_string();
                            text.push('\u{2026}');
                            width = fonts.width(&font, &text);
                            done = true;
                        }
                        // Text belongs to the element around it.
                        if let Some(node) = kid.node.or(self.b[kid.parent].node) { out.hits.push(Hit { node, rect: (px, line.y + y, width, line.h), clip: state.clip, anchor: state.anchor }); }
                        if !text.trim().is_empty() { self.put(out, Command::Text { text, font, color: style.color, space: piece.space }, (px, py, width, up + down), state); }
                        let color = style.decoration_color.unwrap_or(style.color);
                        let thick = (font.size / 16 / PX * PX).max(PX);
                        let mut rule = |at: i32| self.put(out, Command::Fill { radii: [0; 4], color }, (px, at / PX * PX, width, thick), state);
                        if style.underline { rule(py + (font.size / 9).max(PX) + PX / 2); }
                        if style.line_through { rule(py - font.size * 3 / 10); }
                        if style.overline { rule(py - up); }
                    }
                }
            }
        }
    }

    /// Marks inside form controls, and the caret.
    fn control(&self, id: usize, x: i32, y: i32, state: State, out: &mut Layout) {
        let bx = &self.b[id];
        let Kind::Control(control) = bx.kind else { return; };
        let Some(node) = bx.node else { return; };
        let doc = self.input.doc;
        let color = bx.style.color;
        let accent = 0xFF10_1010;
        let number = |name: &str, default: i32| doc.attr(node, name).map_or(default, super::super::svg::fixed);
        let share = |default_max: i32| {
            let (min, max) = (number("min", 0), number("max", default_max));
            let value = if control == Control::Range { number("value", (min + max) / 2) } else { number("value", min) };
            if max > min { ((value - min).clamp(0, max - min) as i64 * 1000 / (max - min) as i64) as i32 } else { 0 }
        };
        let area = (x, y, bx.w, bx.h);
        match control {
            Control::Check | Control::Radio => if doc.has_attr(node, "checked") {
                let radius = if control == Control::Radio { bx.w / 2 } else { 2 * PX };
                self.put(out, Command::Fill { radii: [radius; 4], color: accent }, area, state);
                if control == Control::Check { self.put(out, Command::Check(0xFFFF_FFFF), area, state); }
                else { self.put(out, Command::Fill { radii: [bx.w / 6; 4], color: 0xFFFF_FFFF }, (x + bx.w / 3, y + bx.h / 3, bx.w / 3, bx.h / 3), state); }
            },
            Control::Select => self.put(out, Command::Arrow(color), (x + bx.w - 16 * PX, y + (bx.h - 8 * PX) / 2, 10 * PX, 8 * PX), state),
            Control::Range => {
                let middle = y + bx.h / 2;
                let knob = 14 * PX;
                let at = x + (bx.w - knob) / 100 * share(100 * 256) / 10;
                self.put(out, Command::Fill { radii: [2 * PX; 4], color: 0xFFD0_D0D0 }, (x, middle - 2 * PX, bx.w, 4 * PX), state);
                self.put(out, Command::Fill { radii: [2 * PX; 4], color: accent }, (x, middle - 2 * PX, at - x + knob / 2, 4 * PX), state);
                self.put(out, Command::Fill { radii: [knob / 2; 4], color: accent }, (at, middle - knob / 2, knob, knob), state);
            }
            Control::Progress => self.put(out, Command::Fill { radii: radii(&bx.style, bx.w, bx.h), color: accent }, (x, y, (bx.w as i64 * share(256) as i64 / 1000) as i32, bx.h), state),
            Control::Color => {
                let value = super::super::css::parse_color(doc.attr(node, "value").unwrap_or("#000"), 0).unwrap_or(0xFF00_0000);
                self.put(out, Command::Fill { radii: [2 * PX; 4], color: value }, (x + 4 * PX, y + 4 * PX, bx.w - 8 * PX, bx.h - 8 * PX), state);
            }
            Control::Text | Control::Area => if self.input.pointer.focus == Some(node) {
                let empty = if control == Control::Text { doc.attr(node, "value").unwrap_or("").is_empty() } else { doc.text_content(node).is_empty() };
                let last = bx.lines.last();
                let (up, down) = self.input.fonts.extent(&bx.style.font());
                let piece = last.and_then(|line| line.pieces.iter().rev().find(|piece| matches!(piece.what, Piece::Text(..))));
                let inner = self.inner(id, bx.w);
                let (cx, base) = match (piece, last) {
                    (Some(piece), Some(line)) => (if empty { piece.x } else { piece.x + piece.w }, line.baseline),
                    (None, Some(line)) => (inner.0, line.baseline),
                    _ => (inner.0, inner.1 + up),
                };
                let cx = cx.min(bx.w - inner.0);
                self.put(out, Command::Fill { radii: [0; 4], color }, (x + cx, y + base - up, PX, up + down), state);
            },
        }
    }
}
