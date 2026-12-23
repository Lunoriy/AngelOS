//! TrueType faces for web pages: metrics, outlines and a glyph cache.
//!
//! The faces are compiled in, already cut to the scripts the browser shows
//! (`scripts/gen-web-fonts.py`). Only what these files contain is read: `cmap`
//! format 4, `hmtx`, `loca` and `glyf` with composite glyphs.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use super::raster::{Mask, Path};

/// Layout unit: 1/64 pixel.
pub const PX: i32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, PartialOrd, Ord)]
pub enum Family { #[default] Serif, Sans, Mono }

/// Everything that decides how a run of text looks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Font {
    pub family: Family,
    pub bold: bool,
    pub italic: bool,
    /// Size of the em square in layout units.
    pub size: i32,
    pub letter_spacing: i32,
}

struct Face {
    data: &'static [u8],
    units: i32,
    ascent: i32,
    descent: i32,
    metrics: usize,
    metric_count: usize,
    loca: usize,
    long_loca: bool,
    glyf: usize,
    cmap: usize,
    /// Advance of the ASCII characters, in font units.
    ascii: [u16; 128],
}

fn u16_at(data: &[u8], at: usize) -> usize {
    data.get(at..at + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize)
}
fn i16_at(data: &[u8], at: usize) -> i32 { u16_at(data, at) as u16 as i16 as i32 }
fn u32_at(data: &[u8], at: usize) -> usize { u16_at(data, at) << 16 | u16_at(data, at + 2) }

impl Face {
    fn new(data: &'static [u8]) -> Self {
        let table = |name: &[u8; 4]| (0..u16_at(data, 4)).map(|index| 12 + index * 16)
            .find(|at| data.get(*at..*at + 4) == Some(name)).map_or(data.len(), |at| u32_at(data, at + 8));
        let (head, hhea, cmap) = (table(b"head"), table(b"hhea"), table(b"cmap"));
        let format4 = (0..u16_at(data, cmap + 2)).map(|index| cmap + u32_at(data, cmap + 4 + index * 8 + 4))
            .find(|at| u16_at(data, *at) == 4).unwrap_or(data.len());
        let mut face = Self {
            data, units: i16_at(data, head + 18).max(1), ascent: i16_at(data, hhea + 4), descent: -i16_at(data, hhea + 6),
            metrics: table(b"hmtx"), metric_count: u16_at(data, hhea + 34).max(1), loca: table(b"loca"),
            long_loca: u16_at(data, head + 50) == 1, glyf: table(b"glyf"), cmap: format4, ascii: [0; 128],
        };
        for code in 32..127 { face.ascii[code] = face.advance(face.glyph(code as u32)) as u16; }
        face
    }

    fn glyph(&self, code: u32) -> usize {
        if code > 0xFFFF { return 0; }
        let (data, at, code) = (self.data, self.cmap, code as usize);
        let doubled = u16_at(data, at + 6);
        // Binary search for the first segment whose end is not below the code.
        let (mut low, mut high) = (0, doubled / 2);
        while low < high {
            let middle = (low + high) / 2;
            if u16_at(data, at + 14 + middle * 2) < code { low = middle + 1; } else { high = middle; }
        }
        if low >= doubled / 2 { return 0; }
        let (starts, deltas) = (at + 16 + doubled, at + 16 + 2 * doubled);
        let start = u16_at(data, starts + low * 2);
        if start > code { return 0; }
        let delta = u16_at(data, deltas + low * 2);
        let offset_at = at + 16 + 3 * doubled + low * 2;
        match u16_at(data, offset_at) {
            0 => (code + delta) & 0xFFFF,
            offset => match u16_at(data, offset_at + offset + (code - start) * 2) {
                0 => 0,
                glyph => (glyph + delta) & 0xFFFF,
            },
        }
    }

    fn advance(&self, glyph: usize) -> i32 {
        u16_at(self.data, self.metrics + glyph.min(self.metric_count - 1) * 4) as i32
    }

    /// Append the outline of `glyph`. `map` turns font units into path units.
    fn outline(&self, glyph: usize, path: &mut Path, depth: u8, map: &dyn Fn(i32, i32) -> (i32, i32)) {
        let place = |index: usize| if self.long_loca { u32_at(self.data, self.loca + index * 4) }
            else { u16_at(self.data, self.loca + index * 2) * 2 };
        let (from, to) = (place(glyph), place(glyph + 1));
        let Some(data) = self.data.get(self.glyf + from..self.glyf + to).filter(|data| data.len() > 10) else { return; };
        let contours = i16_at(data, 0);
        if contours < 0 {
            if depth < 4 { self.composite(data, path, depth, map); }
            return;
        }
        let contours = contours as usize;
        let count = u16_at(data, 10 + (contours.max(1) - 1) * 2) + 1;
        let mut at = 10 + contours * 2;
        at += 2 + u16_at(data, at);
        let mut flags = Vec::with_capacity(count);
        while flags.len() < count {
            let Some(flag) = data.get(at).copied() else { return; };
            at += 1;
            flags.push(flag);
            if flag & 8 != 0 {
                let Some(repeat) = data.get(at).copied() else { return; };
                at += 1;
                for _ in 0..repeat { flags.push(flag); }
            }
        }
        let mut read = |short: u8, same: u8| {
            let mut value = 0;
            flags[..count].iter().map(|flag| {
                if flag & short != 0 {
                    let step = data.get(at).copied().unwrap_or(0) as i32;
                    at += 1;
                    value += if flag & same != 0 { step } else { -step };
                } else if flag & same == 0 {
                    value += i16_at(data, at);
                    at += 2;
                }
                value
            }).collect::<Vec<i32>>()
        };
        let (xs, ys) = (read(2, 16), read(4, 32));
        let mut start = 0;
        for contour in 0..contours {
            let end = u16_at(data, 10 + contour * 2) + 1;
            if end > count || end <= start { return; }
            let points: Vec<(bool, (i32, i32))> = (start..end).map(|index| (flags[index] & 1 != 0, map(xs[index], ys[index]))).collect();
            start = end;
            trace(&points, path);
        }
    }

    fn composite(&self, data: &[u8], path: &mut Path, depth: u8, map: &dyn Fn(i32, i32) -> (i32, i32)) {
        let mut at = 10;
        loop {
            let (flags, glyph) = (u16_at(data, at), u16_at(data, at + 2));
            at += 4;
            let (dx, dy) = if flags & 1 != 0 { at += 4; (i16_at(data, at - 4), i16_at(data, at - 2)) }
                else { at += 2; (data.get(at - 2).map_or(0, |b| *b as i8 as i32), data.get(at - 1).map_or(0, |b| *b as i8 as i32)) };
            // 2x2 matrix in 2.14 fixed point.
            let mut matrix = [1 << 14, 0, 0, 1 << 14];
            if flags & 8 != 0 { matrix[0] = i16_at(data, at); matrix[3] = matrix[0]; at += 2; }
            else if flags & 0x40 != 0 { matrix[0] = i16_at(data, at); matrix[3] = i16_at(data, at + 2); at += 4; }
            else if flags & 0x80 != 0 { for (index, entry) in matrix.iter_mut().enumerate() { *entry = i16_at(data, at + index * 2); } at += 8; }
            self.outline(glyph, path, depth + 1, &|x, y| map(
                ((x as i64 * matrix[0] as i64 + y as i64 * matrix[2] as i64) >> 14) as i32 + dx,
                ((x as i64 * matrix[1] as i64 + y as i64 * matrix[3] as i64) >> 14) as i32 + dy));
            if flags & 0x20 == 0 || at >= data.len() { return; }
        }
    }
}

/// One TrueType contour: points on the curve, and control points between them.
fn trace(points: &[(bool, (i32, i32))], path: &mut Path) {
    let middle = |a: (i32, i32), b: (i32, i32)| ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
    let count = points.len();
    let first = points.iter().position(|point| point.0);
    let (start, offset) = match first {
        Some(index) => (points[index].1, index + 1),
        None => (middle(points[count - 1].1, points[0].1), 0),
    };
    path.move_to(start.0, start.1);
    let mut control: Option<(i32, i32)> = None;
    for step in 0..count {
        let (on, point) = points[(offset + step) % count];
        match (on, control) {
            (true, None) => path.line_to(point.0, point.1),
            (true, Some(c)) => { path.quad_to(c.0, c.1, point.0, point.1); control = None; }
            (false, None) => control = Some(point),
            (false, Some(c)) => {
                let on = middle(c, point);
                path.quad_to(c.0, c.1, on.0, on.1);
                control = Some(point);
            }
        }
    }
    if let Some(c) = control { path.quad_to(c.0, c.1, start.0, start.1); }
}

/// The compiled-in faces and the glyphs drawn so far.
pub struct Fonts {
    faces: Vec<Face>,
    cache: BTreeMap<u64, Mask>,
}

/// Glyphs kept before the cache starts over.
const MAX_CACHE: usize = 4096;

impl Fonts {
    pub fn new() -> Self {
        let files: [&'static [u8]; 6] = [
            include_bytes!("../../../assets/font/web/serif.ttf"), include_bytes!("../../../assets/font/web/serif-bold.ttf"),
            include_bytes!("../../../assets/font/web/sans.ttf"), include_bytes!("../../../assets/font/web/sans-bold.ttf"),
            include_bytes!("../../../assets/font/web/mono.ttf"), include_bytes!("../../../assets/font/web/mono-bold.ttf"),
        ];
        Self { faces: files.into_iter().map(Face::new).collect(), cache: BTreeMap::new() }
    }

    fn index(font: &Font) -> usize { font.family as usize * 2 + font.bold as usize }

    /// Face and glyph for a character. Signs a face lacks come from another one.
    fn find(&self, font: &Font, ch: char) -> (usize, usize) {
        let first = Self::index(font);
        let bold = font.bold as usize;
        for index in [first, 2 + bold, 4 + bold, bold] {
            let glyph = self.faces[index].glyph(ch as u32);
            if glyph != 0 { return (index, glyph); }
        }
        (first, 0)
    }

    /// Height above and depth below the baseline, in layout units.
    pub fn extent(&self, font: &Font) -> (i32, i32) {
        let face = &self.faces[Self::index(font)];
        // Whole pixels, like other browsers, so lines have even distances.
        let scale = |value: i32| (value as i64 * font.size as i64 / face.units as i64 + PX as i64 / 2) as i32 / PX * PX;
        (scale(face.ascent), scale(face.descent))
    }

    pub fn advance(&self, font: &Font, ch: char) -> i32 {
        let mut face = &self.faces[Self::index(font)];
        let units = if (ch as u32) < 128 { face.ascii[ch as usize] as i32 } else {
            match ch {
                '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{FE0F}' | '\u{AD}' => return 0,
                // Icon fonts put pictures here; without the font there is nothing to show.
                '\u{E000}'..='\u{F8FF}' => return font.size,
                _ => { let (index, glyph) = self.find(font, ch); face = &self.faces[index]; face.advance(glyph) }
            }
        };
        (units as i64 * font.size as i64 / face.units as i64) as i32 + font.letter_spacing
    }

    pub fn width(&self, font: &Font, text: &str) -> i32 { text.chars().map(|ch| self.advance(font, ch)).sum() }

    /// Coverage of one glyph; `phase` is the pen position in quarter pixels.
    pub fn glyph(&mut self, font: &Font, ch: char, phase: u8) -> &Mask {
        let index = Self::index(font);
        let key = (ch as u64) << 40 | (font.size as u64 & 0xFF_FFFF) << 8 | (index as u64) << 4 | (font.italic as u64) << 3 | phase as u64;
        if !self.cache.contains_key(&key) {
            if self.cache.len() >= MAX_CACHE { self.cache.clear(); }
            let (index, glyph) = self.find(font, ch);
            let face = &self.faces[index];
            let mut path = Path::new();
            let (size, units) = (font.size as i64 * 4, face.units as i64);
            let italic = font.italic;
            face.outline(glyph, &mut path, 0, &|x, y| {
                // Font units grow upwards; a slant of 12 degrees stands in for an italic face.
                let x = if italic { x + y * 27 / 128 } else { x };
                ((x as i64 * size / units) as i32 + phase as i32 * 64, -(y as i64 * size / units) as i32)
            });
            if matches!(ch, '\u{E000}'..='\u{F8FF}' | '\u{200B}'..='\u{200F}' | '\u{FEFF}' | '\u{FE0F}' | '\u{AD}') { path = Path::new(); }
            let mask = path.fill(false, 512).unwrap_or_default();
            self.cache.insert(key, mask);
        }
        &self.cache[&key]
    }
}

impl Default for Fonts {
    fn default() -> Self { Self::new() }
}
