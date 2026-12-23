//! Lines of text: white space, line breaking, baselines and alignment.

use super::super::css::{Case, Float, LineHeight, Style, TextAlign, VerticalAlign};
use super::super::face::{Fonts, PX};
use super::{hangs, Engine, Floats, Kind};
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Piece {
    /// Bytes `start..end` of the line text.
    Text(usize, usize),
    /// Background of an inline box: does it start and end on this line?
    Frame(bool, bool),
    Atomic,
}

/// Part of a line at its final place. `y` is the baseline for text and the top
/// for everything else.
#[derive(Clone, Copy, Debug)]
pub struct Placed { pub what: Piece, pub id: usize, pub x: i32, pub y: i32, pub w: i32, pub h: i32, /// Added to every space of justified text.
    pub space: i32 }

pub struct Line { pub y: i32, pub h: i32, pub baseline: i32, pub pieces: Vec<Placed> }

#[derive(Clone, Copy, Debug)]
enum Item { Text(usize, usize, usize), Open(usize), Close(usize), Atomic(usize), Float(usize), Absolute(usize), Break }

/// Something with a width on the current line.
#[derive(Clone, Copy, Debug)]
enum Part { Text { id: usize, start: usize, end: usize, w: i32 }, Open(usize, i32), Close(usize, i32), Atomic(usize, i32) }

impl Part {
    fn width(&self) -> i32 { match self { Part::Text { w, .. } | Part::Open(_, w) | Part::Close(_, w) | Part::Atomic(_, w) => *w } }
}

pub fn line_height(fonts: &Fonts, style: &Style) -> i32 {
    match style.line_height {
        LineHeight::Normal => { let (up, down) = fonts.extent(&style.font()); up + down }
        LineHeight::Length(height) => height,
        LineHeight::Factor(factor) => (style.font_size as i64 * factor as i64 / 1000) as i32,
    }
}

/// Height above and below the baseline, with the leading split evenly.
fn strut(fonts: &Fonts, style: &Style) -> (i32, i32) {
    let (up, down) = fonts.extent(&style.font());
    let lead = line_height(fonts, style) - up - down;
    // Baselines sit on whole pixels.
    let top = (lead >> 1) / PX * PX;
    (up + top, down + lead - top)
}

/// Characters that may be separated from their neighbours.
fn breaks_around(ch: char) -> bool { matches!(ch as u32, 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0x1F300..=0x1FAFF) }

impl Engine<'_> {
    /// The content as one flat list, with white space collapsed.
    fn items(&self, id: usize) -> (Vec<Item>, String) {
        let (mut items, mut text) = (Vec::new(), String::new());
        // True after a space, so the next one is dropped. Starts a line.
        let mut space = true;
        self.collect(&self.b[id].kids, &mut items, &mut text, &mut space);
        (items, text)
    }

    fn collect(&self, kids: &[usize], items: &mut Vec<Item>, text: &mut String, space: &mut bool) {
        for id in kids {
            let bx = &self.b[*id];
            if bx.style.out_of_flow() { items.push(Item::Absolute(*id)); continue; }
            if bx.style.float != Float::None { items.push(Item::Float(*id)); continue; }
            match bx.kind {
                Kind::Text => {
                    let mut start = text.len();
                    let mode = bx.style.white_space;
                    let mut word_start = true;
                    for ch in bx.text.chars() {
                        let blank = matches!(ch, ' ' | '\t' | '\r' | '\n' | '\u{C}');
                        if ch == '\n' && mode.keeps_lines() {
                            if text.len() > start { items.push(Item::Text(*id, start, text.len())); }
                            items.push(Item::Break);
                            start = text.len();
                            *space = true;
                        } else if blank && !mode.keeps_spaces() {
                            if !*space { text.push(' '); }
                            *space = true;
                        } else if blank {
                            if ch == '\t' { let column = text[start..].chars().count(); for _ in 0..8 - column % 8 { text.push(' '); } } else if ch != '\r' { text.push(' '); }
                            *space = false;
                        } else {
                            match bx.style.case {
                                Case::None => text.push(ch),
                                Case::Upper => text.extend(ch.to_uppercase()),
                                Case::Lower => text.extend(ch.to_lowercase()),
                                Case::Capitalize => if word_start { text.extend(ch.to_uppercase()) } else { text.push(ch) },
                            }
                            if ch != '\u{200B}' { *space = false; }
                        }
                        word_start = !ch.is_alphanumeric() && ch != '\'' && ch != '\u{2019}';
                    }
                    if text.len() > start { items.push(Item::Text(*id, start, text.len())); }
                }
                Kind::Inline => {
                    items.push(Item::Open(*id));
                    self.collect(&bx.kids, items, text, space);
                    items.push(Item::Close(*id));
                }
                Kind::Break => { items.push(Item::Break); *space = true; }
                _ => { items.push(Item::Atomic(*id)); *space = false; }
            }
        }
    }

    /// Left or right margin, border and padding of an inline box.
    fn edge(&self, id: usize, side: usize, base: i32) -> i32 {
        let style = &self.b[id].style;
        style.margin[side].resolve(Some(base)).unwrap_or(0) + style.border_width(side) + style.padding[side].resolve(base)
    }

    pub(super) fn prefer_inline(&mut self, id: usize) -> (i32, i32) {
        let (items, text) = self.items(id);
        let indent = self.b[id].style.text_indent.px;
        let (mut min, mut max, mut line, mut word, mut trail, mut floats) = (0, 0, indent, 0, 0, 0);
        for item in items {
            match item {
                Item::Text(id, start, end) => {
                    let style = self.b[id].style.clone();
                    let font = style.font();
                    for ch in text[start..end].chars() {
                        let w = self.input.fonts.advance(&font, ch);
                        line += w;
                        if ch == ' ' && style.white_space.wraps() { min = min.max(word); word = 0; trail += w; }
                        else { word += w; trail = 0; if style.white_space.wraps() && (breaks_around(ch) || ch == '-' || ch == '\u{200B}') { min = min.max(word); word = 0; } }
                    }
                }
                Item::Open(id) => { let w = self.edge(id, 3, 0); line += w; word += w; }
                Item::Close(id) => { let w = self.edge(id, 1, 0); line += w; word += w; }
                Item::Atomic(id) => {
                    let margin = self.margins(id, 0);
                    let (a, b) = self.prefer(id);
                    min = min.max(word).max(a + margin[1] + margin[3]);
                    word = 0;
                    trail = 0;
                    line += b + margin[1] + margin[3];
                }
                Item::Float(id) => { let margin = self.margins(id, 0); let (a, b) = self.prefer(id); min = min.max(a + margin[1] + margin[3]); floats += b + margin[1] + margin[3]; }
                Item::Absolute(_) => {}
                Item::Break => { min = min.max(word); max = max.max(line - trail); line = 0; word = 0; trail = 0; }
            }
        }
        (min.max(word), max.max(line - trail) + floats)
    }

    /// Break the content of `id` into lines. Returns the content height.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn inline(&mut self, id: usize, ix: i32, iy: i32, w: i32, inner_h: Option<i32>, floats: &mut Floats, fx: i32, fy: i32) -> i32 {
        let (items, text) = self.items(id);
        let root = self.b[id].style.clone();
        let (up, down) = strut(self.input.fonts, &root);
        let mut flow = Flow {
            id, text, ix, w, y: iy, fx, fy, strut: up + down, line: Vec::new(), line_w: root.text_indent.resolve(w), indent: root.text_indent.resolve(w),
            chunk: Vec::new(), chunk_w: 0, chunk_trail: 0, open: Vec::new(), lines: Vec::new(), left: 0, right: 0,
        };
        flow.band(floats);
        for item in items {
            match item {
                Item::Text(id, start, end) => {
                    let style = self.b[id].style.clone();
                    let font = style.font();
                    let wraps = style.white_space.wraps();
                    let (mut from, mut width) = (start, 0);
                    let mut previous = ' ';
                    for (offset, ch) in flow.text[start..end].char_indices().collect::<Vec<_>>() {
                        let at = start + offset;
                        let advance = self.input.fonts.advance(&font, ch);
                        if ch == ' ' && wraps {
                            if at > from { flow.add(Part::Text { id, start: from, end: at, w: width }); }
                            flow.add(Part::Text { id, start: at, end: at + 1, w: advance });
                            flow.chunk_trail = if hangs(style.white_space) { advance } else { 0 };
                            flow.commit(self, floats);
                            (from, width) = (at + 1, 0);
                            previous = ch;
                            continue;
                        }
                        // A break may come before this character.
                        let chance = wraps && (breaks_around(ch) || breaks_around(previous) || previous == '\u{200B}'
                            || (previous == '-' && ch.is_alphanumeric() && at > from + 1) || (previous == '/' && ch.is_alphanumeric() && width > 40 * PX));
                        let forced = wraps && style.break_words && flow.chunk_w + width + advance > flow.right - flow.left && at > from;
                        if (chance || forced) && at > from {
                            flow.add(Part::Text { id, start: from, end: at, w: width });
                            flow.commit(self, floats);
                            (from, width) = (at, 0);
                        }
                        width += advance;
                        previous = ch;
                    }
                    if end > from { flow.add(Part::Text { id, start: from, end, w: width }); }
                }
                Item::Open(id) => { let edge = self.edge(id, 3, w); flow.add(Part::Open(id, edge)); }
                Item::Close(id) => { let edge = self.edge(id, 1, w); flow.add(Part::Close(id, edge)); }
                Item::Atomic(id) => {
                    let wraps = root.white_space.wraps();
                    if wraps { flow.commit(self, floats); }
                    let width = self.shrink(id, w);
                    self.layout(id, w, inner_h, Some(width), None, &mut Floats::default(), 0, 0);
                    let margin = self.b[id].margin;
                    flow.add(Part::Atomic(id, self.b[id].w + margin[1] + margin[3]));
                    if wraps { flow.commit(self, floats); }
                }
                Item::Float(id) => {
                    let need = self.shrink(id, w) + self.b[id].margin[1] + self.b[id].margin[3];
                    // Beside the line when there is room, otherwise below it.
                    let beside = flow.line_w + flow.chunk_w + need <= flow.right - flow.left || (flow.line.is_empty() && flow.chunk.is_empty());
                    let top = fy + flow.y + if beside { 0 } else { flow.strut };
                    self.place_float(id, ix, w, inner_h, top, floats, fx, fy);
                    flow.band(floats);
                }
                Item::Absolute(id) => {
                    // A block starts on a line of its own, an inline box right here.
                    let x = if self.b[id].style.display.inline_level() || !flow.line.is_empty() { flow.left - fx + flow.line_w + flow.chunk_w } else { ix };
                    self.b[id].stay = (x, flow.y);
                }
                Item::Break => { flow.commit(self, floats); flow.finish(self, true, floats); }
            }
        }
        flow.commit(self, floats);
        let seen = |part: &Part| match part { Part::Text { start, end, .. } => flow.text[*start..*end].chars().any(|ch| ch != ' '), Part::Open(id, _) | Part::Close(id, _) => self.b[*id].style.border_width(0) > 0 || self.b[*id].style.background >> 24 != 0, Part::Atomic(..) => true };
        if flow.line.iter().any(seen) || flow.line.iter().any(|part| part.width() != 0 && !matches!(part, Part::Text { .. })) { flow.finish(self, true, floats); }
        let height = flow.y - iy;
        let bx = &mut self.b[id];
        bx.baseline = flow.lines.first().map(|first| (first.baseline, flow.lines.last().map_or(first.baseline, |last| last.baseline)));
        bx.lines = flow.lines;
        bx.line_text = flow.text;
        height
    }
}

/// The line being filled.
struct Flow {
    id: usize,
    text: String,
    ix: i32,
    w: i32,
    y: i32,
    fx: i32,
    fy: i32,
    strut: i32,
    line: Vec<Part>,
    line_w: i32,
    indent: i32,
    /// Parts that may not be separated from each other.
    chunk: Vec<Part>,
    chunk_w: i32,
    chunk_trail: i32,
    /// Inline boxes that continue from the line before.
    open: Vec<usize>,
    lines: Vec<Line>,
    /// Free range of the line, in float coordinates.
    left: i32,
    right: i32,
}

impl Flow {
    fn band(&mut self, floats: &Floats) {
        (self.left, self.right) = floats.band(self.fy + self.y, self.strut, self.fx + self.ix, self.fx + self.ix + self.w);
    }

    fn add(&mut self, part: Part) { self.chunk_w += part.width(); self.chunk.push(part); }

    /// A break is possible here: move the chunk to the line, or to a new one.
    fn commit(&mut self, engine: &mut Engine, floats: &mut Floats) {
        if self.chunk.is_empty() { return; }
        let need = self.chunk_w - self.chunk_trail;
        if self.line_w + need > self.right - self.left && !self.line.iter().all(|part| matches!(part, Part::Open(..))) { self.finish(engine, false, floats); }
        // Nothing on the line yet and still too narrow: go below the floats.
        while self.line.is_empty() && self.line_w + need > self.right - self.left && self.right - self.left < self.w {
            match floats.next_edge(self.fy + self.y) { Some(edge) => self.y = edge - self.fy, None => break }
            self.band(floats);
        }
        self.line_w += self.chunk_w;
        self.line.append(&mut self.chunk);
        (self.chunk_w, self.chunk_trail) = (0, 0);
    }

    /// Place the parts of the line.
    fn finish(&mut self, engine: &mut Engine, last: bool, floats: &mut Floats) {
        let mut parts = core::mem::take(&mut self.line);
        // White space at the end hangs over the edge and counts for nothing.
        for part in parts.iter_mut().rev() {
            match part {
                Part::Text { id, start, end, w } if hangs(engine.b[*id].style.white_space) && self.text[*start..*end].bytes().all(|byte| byte == b' ') => { *end = *start; self.line_w -= *w; *w = 0; }
                Part::Close(_, 0) | Part::Open(_, 0) => {}
                _ => break,
            }
        }
        let fonts = engine.input.fonts;
        let root = engine.b[self.id].style.clone();
        let (up, down) = strut(fonts, &root);
        // First pass: how far the line reaches above and below its baseline.
        let (mut top, mut bottom) = (-up, down);
        let shift_of = |engine: &Engine, id: usize, parent_shift: i32, parent: &Style| {
            let style = &engine.b[id].style;
            let own = |value: i32| parent_shift + value;
            match style.vertical_align {
                VerticalAlign::Sub => own(parent.font_size / 5), VerticalAlign::Super => own(-parent.font_size / 3),
                VerticalAlign::Raise(length) => own(-length.resolve(line_height(fonts, style))),
                VerticalAlign::Middle => { let (a, d) = fonts.extent(&style.font()); own(-parent.font_size * 26 / 100 + (a - d) / 2) }
                VerticalAlign::TextTop => { let ((pa, _), (a, _)) = (fonts.extent(&parent.font()), fonts.extent(&style.font())); own(a - pa) }
                VerticalAlign::TextBottom => { let ((_, pd), (_, d)) = (fonts.extent(&parent.font()), fonts.extent(&style.font())); own(pd - d) }
                _ => parent_shift,
            }
        };
        struct Level { id: usize, shift: i32, x: i32, starts: bool }
        let mut stack: Vec<Level> = Vec::new();
        for id in &self.open {
            let (shift, parent) = stack.last().map_or((0, root.clone()), |level| (level.shift, engine.b[level.id].style.clone()));
            stack.push(Level { id: *id, shift: shift_of(engine, *id, shift, &parent), x: 0, starts: false });
        }
        let opening = stack.len();
        let mut spots: Vec<i32> = Vec::with_capacity(parts.len());
        let mut edges: Vec<(usize, bool)> = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            let (shift, parent) = stack.last().map_or((0, root.clone()), |level| (level.shift, engine.b[level.id].style.clone()));
            let mut spot = shift;
            match part {
                Part::Open(id, _) => {
                    let own = shift_of(engine, *id, shift, &parent);
                    let (a, d) = strut(fonts, &engine.b[*id].style);
                    top = top.min(own - a);
                    bottom = bottom.max(own + d);
                    stack.push(Level { id: *id, shift: own, x: 0, starts: true });
                    spot = own;
                }
                Part::Close(..) => { stack.pop(); }
                Part::Text { .. } => {}
                Part::Atomic(id, _) => {
                    let bx = &engine.b[*id];
                    let height = bx.h + bx.margin[0] + bx.margin[2];
                    let hides = bx.style.hide_y && !matches!(bx.kind, Kind::Control(_));
                    let above = match bx.baseline { Some((_, last)) if !hides && !bx.kind.replaced() => last + bx.margin[0], _ => height };
                    let (a, d) = fonts.extent(&parent.font());
                    // `spot` is the top edge of the margin box.
                    spot = match bx.style.vertical_align {
                        VerticalAlign::Top | VerticalAlign::Bottom => { edges.push((index, bx.style.vertical_align == VerticalAlign::Top)); 0 }
                        VerticalAlign::Middle => shift - parent.font_size * 26 / 100 - height / 2,
                        VerticalAlign::TextTop => shift - a, VerticalAlign::TextBottom => shift + d - height,
                        VerticalAlign::Sub => shift + parent.font_size / 5 - above, VerticalAlign::Super => shift - parent.font_size / 3 - above,
                        VerticalAlign::Raise(length) => shift - length.resolve(line_height(fonts, &bx.style)) - above,
                        VerticalAlign::Baseline => shift - above,
                    };
                    if !matches!(bx.style.vertical_align, VerticalAlign::Top | VerticalAlign::Bottom) { top = top.min(spot); bottom = bottom.max(spot + height); }
                }
            }
            spots.push(spot);
        }
        for (index, at_top) in &edges {
            if let Part::Atomic(id, _) = parts[*index] {
                let height = engine.b[id].h + engine.b[id].margin[0] + engine.b[id].margin[2];
                if height > bottom - top { if *at_top { bottom = top + height; } else { top = bottom - height; } }
                spots[*index] = if *at_top { top } else { bottom - height };
            }
        }
        let height = bottom - top;
        let baseline = self.y - top;
        // Second pass: left to right.
        let free = self.right - self.left - self.line_w;
        let spaces = parts.iter().filter(|part| matches!(part, Part::Text { start, end, .. } if self.text.get(*start..*end) == Some(" "))).count() as i32;
        let (mut x, mut space) = (self.left - self.fx, 0);
        match root.text_align {
            TextAlign::Center => x += free.max(0) / 2,
            TextAlign::Right => x += free.max(0),
            TextAlign::Justify if !last && spaces > 0 && free > 0 => space = free / spaces,
            _ => {}
        }
        if self.lines.is_empty() { x += self.indent; }
        let mut pieces: Vec<Placed> = Vec::new();
        let mut open: Vec<Level> = Vec::new();
        let base = self.w;
        let mut frames: Vec<Placed> = Vec::new();
        let mut frame = |engine: &mut Engine, level: &Level, end: i32, ends: bool| {
            let style = engine.b[level.id].style.clone();
            let (a, d) = fonts.extent(&style.font());
            let (pt, pb) = (style.padding[0].resolve(base) + style.border_width(0), style.padding[2].resolve(base) + style.border_width(2));
            let placed = Placed { what: Piece::Frame(level.starts, ends), id: level.id, x: level.x, y: baseline + level.shift - a - pt, w: end - level.x, h: a + d + pt + pb, space: 0 };
            // The box itself is the rectangle around all its lines.
            let bx = &mut engine.b[level.id];
            if level.starts { (bx.x, bx.y, bx.w, bx.h) = (placed.x, placed.y, placed.w, placed.h); } else {
                let (right, bottom) = ((bx.x + bx.w).max(placed.x + placed.w), (bx.y + bx.h).max(placed.y + placed.h));
                (bx.x, bx.y) = (bx.x.min(placed.x), bx.y.min(placed.y));
                (bx.w, bx.h) = (right - bx.x, bottom - bx.y);
            }
            frames.push(placed);
        };
        for id in &self.open[..opening] {
            let (shift, parent) = open.last().map_or((0, root.clone()), |level| (level.shift, engine.b[level.id].style.clone()));
            open.push(Level { id: *id, shift: shift_of(engine, *id, shift, &parent), x, starts: false });
        }
        for (part, spot) in parts.iter().zip(&spots) {
            match part {
                Part::Open(id, w) => {
                    let margin = engine.b[*id].style.margin[3].resolve(Some(base)).unwrap_or(0);
                    open.push(Level { id: *id, shift: *spot, x: x + margin, starts: true });
                    x += w;
                }
                Part::Close(id, w) => {
                    x += w;
                    let margin = engine.b[*id].style.margin[1].resolve(Some(base)).unwrap_or(0);
                    if let Some(level) = open.pop() { frame(engine, &level, x - margin, true); }
                }
                Part::Text { id, start, end, w } => {
                    let blank = self.text.get(*start..*end) == Some(" ");
                    let wide = w + if blank { space } else { 0 };
                    // Words of one run are drawn together.
                    let joined = match pieces.last_mut() {
                        Some(Placed { what: Piece::Text(_, last), id: same, w, space: known, .. }) if *same == *id && *last == *start && *known == space => { *last = *end; *w += wide; true }
                        _ => false,
                    };
                    if !joined && end > start { pieces.push(Placed { what: Piece::Text(*start, *end), id: *id, x, y: baseline + spot, w: wide, h: 0, space }); }
                    x += wide;
                }
                Part::Atomic(id, w) => {
                    let bx = &mut engine.b[*id];
                    (bx.x, bx.y) = (x + bx.margin[3], baseline + spot + bx.margin[0]);
                    pieces.push(Placed { what: Piece::Atomic, id: *id, x: bx.x, y: bx.y, w: bx.w, h: bx.h, space: 0 });
                    x += w;
                }
            }
        }
        for level in open.iter().rev() { frame(engine, level, x, false); }
        self.open = open.iter().map(|level| level.id).collect();
        // Backgrounds of outer boxes go first.
        frames.reverse();
        frames.append(&mut pieces);
        self.lines.push(Line { y: self.y, h: height, baseline, pieces: frames });
        self.y += height;
        self.line_w = 0;
        self.band(floats);
    }
}
