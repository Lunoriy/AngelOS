//! Paints the display list of a page into pixels.

use super::css::{mix, Border, BorderStyle, Paint, Shadow, Stop};
use super::face::{Font, Fonts, PX};
use super::image::Image;
use super::layout::{Anchor, Clip, Command, Draw, Hit, Images, Layout};
use super::raster::{Mask, Path};
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

/// Opaque pixels, `0xFFRRGGBB`, without padding between rows.
pub struct Canvas<'a> { pub pixels: &'a mut [u32], pub width: i32, pub height: i32 }

/// A rectangle in whole pixels: left, top, right, bottom.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bounds { pub x0: i32, pub y0: i32, pub x1: i32, pub y1: i32 }

impl Bounds {
    fn cut(self, other: Bounds) -> Bounds { Bounds { x0: self.x0.max(other.x0), y0: self.y0.max(other.y0), x1: self.x1.min(other.x1), y1: self.y1.min(other.y1) } }
    fn empty(self) -> bool { self.x0 >= self.x1 || self.y0 >= self.y1 }
}

/// How far a page and the boxes inside it are scrolled, in pixels.
#[derive(Clone, Debug, Default)]
pub struct Scroll { pub x: i32, pub y: i32, pub inner: BTreeMap<usize, (i32, i32)> }

/// The current pictures of the videos on a page.
pub type Frames = BTreeMap<usize, Rc<Image>>;

fn pixel(value: i32) -> i32 { (value + PX / 2) >> 6 }

#[inline]
fn blend(target: &mut u32, color: u32, cover: u32) {
    // `cover` and the alpha of `color` are 0..=255.
    let alpha = cover * (color >> 24);
    if alpha == 0 { return; }
    if alpha == 255 * 255 { *target = color; return; }
    let alpha = (alpha + 127) / 255;
    let rest = 255 - alpha;
    let below = *target;
    // Two channels at a time.
    let rb = (color & 0xFF00FF) * alpha + (below & 0xFF00FF) * rest + 0x80_0080;
    let g = ((color >> 8) & 0xFF) * alpha + ((below >> 8) & 0xFF) * rest + 0x80;
    let rb = ((rb + ((rb >> 8) & 0xFF00FF)) >> 8) & 0xFF00FF;
    let g = (g + (g >> 8)) >> 8;
    *target = 0xFF00_0000 | rb | g << 8;
}

/// Draws pages and remembers glyphs and scaled pictures between frames.
pub struct Painter {
    pub fonts: Fonts,
    scaled: Vec<(usize, i32, i32, Rc<Image>)>,
    shadows: Vec<((i32, i32, i32, [i32; 4]), Rc<Mask>)>,
}

/// Scaled pictures kept, and the largest one worth keeping whole.
const MAX_SCALED: usize = 48;
const MAX_SCALED_PIXELS: i64 = 6_000_000;

/// The part of the canvas one command may touch.
struct Region { bounds: Bounds, /// Rounded clips: outline and corner radii, in pixels.
    round: Vec<(Bounds, [i32; 4])> }

impl Region {
    /// Coverage from the rounded clips at a pixel, 0..=255.
    #[inline]
    fn cover(&self, x: i32, y: i32) -> u32 {
        let mut cover = 255;
        for (bounds, radii) in &self.round { cover = cover * corner_cover(*bounds, radii, x, y) / 255; }
        cover
    }
}

/// Coverage of a pixel by a box with round corners; radii in layout units.
fn corner_cover(b: Bounds, radii: &[i32; 4], x: i32, y: i32) -> u32 {
    let middle = |a: i32, b: i32| (a + b) / 2;
    let (left, top) = (x < middle(b.x0, b.x1), y < middle(b.y0, b.y1));
    let radius = radii[match (left, top) { (true, true) => 0, (false, true) => 1, (false, false) => 2, (true, false) => 3 }];
    if radius <= 0 { return 255; }
    // Distance of the pixel centre from the edges, layout units.
    let dx = if left { (x - b.x0) * PX + PX / 2 } else { (b.x1 - x) * PX - PX / 2 };
    let dy = if top { (y - b.y0) * PX + PX / 2 } else { (b.y1 - y) * PX - PX / 2 };
    if dx >= radius || dy >= radius { return 255; }
    let (dx, dy) = ((radius - dx) as i64, (radius - dy) as i64);
    let distance = isqrt((dx * dx + dy * dy) as u64) as i32;
    ((radius - distance + PX / 2).clamp(0, PX) * 255 / PX) as u32
}

pub fn isqrt(value: u64) -> u64 {
    if value < 2 { return value; }
    let mut guess = 1u64 << (value.ilog2() / 2 + 1);
    loop { let next = (guess + value / guess) / 2; if next >= guess { return guess; } guess = next; }
}

impl Default for Painter { fn default() -> Self { Self::new() } }

impl Painter {
    pub fn new() -> Self { Self { fonts: Fonts::new(), scaled: Vec::new(), shadows: Vec::new() } }

    /// Forget pictures, for a new page.
    pub fn reset(&mut self) { self.scaled.clear(); self.shadows.clear(); }

    pub fn paint(&mut self, page: &Layout, images: &Images, frames: &Frames, scroll: &Scroll, canvas: &mut Canvas) {
        let whole = Bounds { x0: 0, y0: 0, x1: canvas.width, y1: canvas.height };
        canvas.pixels.fill(page.canvas);
        let shifts: Vec<(i32, i32)> = (0..page.anchors.len()).map(|anchor| shift(page, scroll, anchor as u32)).collect();
        // Clips in pixels on the canvas; a parent always comes first.
        let mut clips: Vec<Region> = Vec::with_capacity(page.clips.len());
        for (index, clip) in page.clips.iter().enumerate() {
            if index == 0 { clips.push(Region { bounds: whole, round: Vec::new() }); continue; }
            let own = place(clip.area, shifts[clip.anchor as usize]);
            let up = &clips[clip.parent as usize];
            let mut round = up.round.clone();
            if clip.radii.iter().any(|radius| *radius > 0) { round.push((own, clip.radii)); }
            let bounds = up.bounds.cut(own);
            clips.push(Region { bounds, round });
        }
        for draw in &page.draws {
            let region = &clips[draw.clip as usize];
            if region.bounds.empty() { continue; }
            self.command(draw, region, shifts[draw.anchor as usize], images, frames, canvas);
        }
    }

    /// One line of text over the page; `y` is the baseline. Returns the end.
    pub fn label(&mut self, canvas: &mut Canvas, x: i32, y: i32, text: &str, font: &Font, color: u32) -> i32 {
        let region = everywhere(canvas);
        self.text(canvas, &region, (x * PX, y * PX), text, font, color, 0);
        x + self.fonts.width(font, text) / PX
    }

    fn command(&mut self, draw: &Draw, region: &Region, by: (i32, i32), images: &Images, frames: &Frames, canvas: &mut Canvas) {
        let area = place(draw.area, by);
        let fade = |color: u32| if draw.alpha >= 256 { color } else { ((color >> 24) * draw.alpha as u32 / 256) << 24 | (color & 0xFF_FFFF) };
        if !matches!(draw.what, Command::Text { .. } | Command::Shadow { .. }) && area.cut(region.bounds).empty() { return; }
        match &draw.what {
            Command::Fill { radii, color } => fill(canvas, region, area, radii, fade(*color)),
            Command::Border { radii, borders } => border(canvas, region, area, radii, borders, &fade),
            Command::Gradient { radii, paint, tile, repeat } => {
                let cut = area.cut(region.bounds);
                gradient(canvas, region, cut, area, radii, paint, place(*tile, by), *repeat, &fade);
            }
            Command::Shadow { radii, shadow, whole } => self.shadow(canvas, region, area, radii, shadow, *whole, &fade),
            Command::Text { text, font, color, space } => self.text(canvas, region, (draw.area.0 + by.0 * PX, draw.area.1 + by.1 * PX), text, font, fade(*color), *space),
            Command::Image { source, radii, tile, repeat } => if let Some(image) = images.get(source) { self.picture(canvas, region, area, radii, image, place(*tile, by), *repeat, draw.alpha); },
            Command::Picture(image) => self.picture(canvas, region, area, &[0; 4], image, area, (false, false), draw.alpha),
            Command::Video(node) => {
                fill(canvas, region, area, &[0; 4], 0xFF00_0000);
                if let Some(frame) = frames.get(node) { video(canvas, region, area, frame); }
            }
            Command::Check(color) => {
                let mut path = Path::new();
                let (w, h) = ((area.x1 - area.x0) * 256, (area.y1 - area.y0) * 256);
                for (index, (x, y)) in [(20, 52), (30, 42), (42, 55), (70, 26), (80, 36), (42, 75)].iter().enumerate() {
                    let at = (area.x0 * 256 + w / 100 * x, area.y0 * 256 + h / 100 * y);
                    if index == 0 { path.move_to(at.0, at.1); } else { path.line_to(at.0, at.1); }
                }
                shape(canvas, region, &path, fade(*color));
            }
            Command::Arrow(color) => {
                let mut path = Path::new();
                let (x, y) = (area.x0 * 256, area.y0 * 256 + 512);
                for (index, (px, py)) in [(0, 0), (4, 4), (8, 0), (9, 1), (4, 6), (-1, 1)].iter().enumerate() {
                    if index == 0 { path.move_to(x + px * 256, y + py * 256); } else { path.line_to(x + px * 256, y + py * 256); }
                }
                shape(canvas, region, &path, fade(*color));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn text(&mut self, canvas: &mut Canvas, region: &Region, pen: (i32, i32), text: &str, font: &Font, color: u32, space: i32) {
        if color >> 24 == 0 { return; }
        let baseline = pixel(pen.1);
        let reach = font.size / PX * 2 + 2;
        if baseline + reach < region.bounds.y0 || baseline - reach > region.bounds.y1 { return; }
        let mut x = pen.0;
        for ch in text.chars() {
            let advance = self.fonts.advance(font, ch) + if ch == ' ' { space } else { 0 };
            if !matches!(ch, ' ' | '\u{A0}' | '\u{200B}') && x + reach * PX > region.bounds.x0 * PX && x < region.bounds.x1 * PX + reach * PX {
                // Quarter pixel positions keep the spacing even.
                let quarter = (x + PX / 8) >> 4;
                let mask = self.fonts.glyph(font, ch, (quarter & 3) as u8);
                stamp(canvas, region, mask, (quarter >> 2) + mask.left, baseline + mask.top, color);
            }
            x += advance;
            if x > region.bounds.x1 * PX + reach * PX { break; }
        }
    }

    /// `image` at another size, from the cache when possible.
    fn scale(&mut self, image: &Rc<Image>, width: i32, height: i32) -> Rc<Image> {
        if image.width as i32 == width && image.height as i32 == height { return image.clone(); }
        let key = Rc::as_ptr(image) as usize;
        if let Some(found) = self.scaled.iter().find(|entry| entry.0 == key && entry.1 == width && entry.2 == height) { return found.3.clone(); }
        let result = Rc::new(resample(image, width, height));
        if self.scaled.len() >= MAX_SCALED { self.scaled.remove(0); }
        self.scaled.push((key, width, height, result.clone()));
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn picture(&mut self, canvas: &mut Canvas, region: &Region, area: Bounds, radii: &[i32; 4], image: &Rc<Image>, tile: Bounds, repeat: (bool, bool), alpha: i32) {
        let cut = area.cut(region.bounds);
        let (tw, th) = (tile.x1 - tile.x0, tile.y1 - tile.y0);
        if cut.empty() || tw <= 0 || th <= 0 || image.width == 0 || image.height == 0 { return; }
        let round = radii.iter().any(|radius| *radius > 0);
        let whole = tw as i64 * th as i64 <= MAX_SCALED_PIXELS;
        let source = if whole { self.scale(image, tw, th) } else { image.clone() };
        for y in cut.y0..cut.y1 {
            let mut v = y - tile.y0;
            if repeat.1 { v = v.rem_euclid(th); } else if v < 0 || v >= th { continue; }
            if !whole { v = (v as i64 * image.height as i64 / th as i64) as i32; }
            let row = &source.pixels[(v as u32 * source.width) as usize..((v as u32 + 1) * source.width) as usize];
            let line = (y * canvas.width) as usize;
            for x in cut.x0..cut.x1 {
                let mut u = x - tile.x0;
                if repeat.0 { u = u.rem_euclid(tw); } else if u < 0 || u >= tw { continue; }
                if !whole { u = (u as i64 * image.width as i64 / tw as i64) as i32; }
                let mut cover = if region.round.is_empty() { 255 } else { region.cover(x, y) };
                if round { cover = cover * corner_cover(area, radii, x, y) / 255; }
                if alpha < 256 { cover = cover * alpha as u32 / 256; }
                blend(&mut canvas.pixels[line + x as usize], row[u as usize], cover);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn shadow(&mut self, canvas: &mut Canvas, region: &Region, area: Bounds, radii: &[i32; 4], shadow: &Shadow, whole: bool, fade: &dyn Fn(u32) -> u32) {
        let color = fade(shadow.color);
        let (dx, dy, spread) = (pixel(shadow.x), pixel(shadow.y), pixel(shadow.spread));
        // The blur radius of CSS is twice the standard deviation.
        let blur = pixel(shadow.blur).clamp(0, 120);
        if shadow.inset {
            let hole = Bounds { x0: area.x0 + dx + spread, y0: area.y0 + dy + spread, x1: area.x1 + dx - spread, y1: area.y1 + dy - spread };
            let cut = area.cut(region.bounds);
            for y in cut.y0..cut.y1 { for x in cut.x0..cut.x1 {
                let inside = (x - hole.x0 + 1).min(hole.x1 - x).min(y - hole.y0 + 1).min(hole.y1 - y);
                let cover = if blur == 0 { if inside <= 0 { 255 } else { 0 } } else { ((blur / 2 - inside).clamp(0, blur) * 255 / blur) as u32 };
                if cover > 0 { blend(&mut canvas.pixels[(y * canvas.width + x) as usize], color, cover * corner_cover(area, radii, x, y) / 255 * region.cover(x, y) / 255); }
            } }
            return;
        }
        let shape = Bounds { x0: area.x0 + dx - spread, y0: area.y0 + dy - spread, x1: area.x1 + dx + spread, y1: area.y1 + dy + spread };
        let grown = Bounds { x0: shape.x0 - blur, y0: shape.y0 - blur, x1: shape.x1 + blur, y1: shape.y1 + blur };
        let cut = grown.cut(region.bounds);
        let (w, h) = (shape.x1 - shape.x0, shape.y1 - shape.y0);
        if cut.empty() || w <= 0 || h <= 0 { return; }
        // Only the corners differ: blur a small box and stretch its middle.
        let corner = radii.iter().max().map_or(0, |radius| radius / PX + 1);
        let least = 2 * (corner + 2 * blur) + 1;
        let (mw, mh) = (w.min(least), h.min(least));
        let key = (mw, mh, blur, *radii);
        let mask = match self.shadows.iter().find(|entry| entry.0 == key) {
            Some(found) => found.1.clone(),
            None => {
                let mask = Rc::new(soft_box(mw, mh, blur, radii));
                if self.shadows.len() >= 32 { self.shadows.remove(0); }
                self.shadows.push((key, mask.clone()));
                mask
            }
        };
        let map = |at: i32, size: i32, small: i32| if size <= small || at < small / 2 { at } else if at >= size - small / 2 { at - (size - small) } else { small / 2 };
        for y in cut.y0..cut.y1 {
            let v = map(y - grown.y0, h + 2 * blur, mask.height);
            for x in cut.x0..cut.x1 {
                // The box itself covers its shadow; a translucent one must not show it.
                if !whole && x >= area.x0 && x < area.x1 && y >= area.y0 && y < area.y1 && corner_cover(area, radii, x, y) == 255 { continue; }
                let u = map(x - grown.x0, w + 2 * blur, mask.width);
                let cover = mask.coverage[(v * mask.width + u) as usize] as u32;
                if cover > 0 { blend(&mut canvas.pixels[(y * canvas.width + x) as usize], color, cover * region.cover(x, y) / 255); }
            }
        }
    }
}

fn everywhere(canvas: &Canvas) -> Region { Region { bounds: Bounds { x0: 0, y0: 0, x1: canvas.width, y1: canvas.height }, round: Vec::new() } }

/// A box with round corners over the page, everything in pixels.
pub fn plate(canvas: &mut Canvas, area: (i32, i32, i32, i32), radius: i32, color: u32) {
    let region = everywhere(canvas);
    fill(canvas, &region, Bounds { x0: area.0, y0: area.1, x1: area.0 + area.2, y1: area.1 + area.3 }, &[radius * PX; 4], color);
}

/// A filled polygon over the page, in pixels.
pub fn polygon(canvas: &mut Canvas, points: &[(i32, i32)], color: u32) {
    let region = everywhere(canvas);
    let mut path = Path::new();
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 { path.move_to(x * 256, y * 256); } else { path.line_to(x * 256, y * 256); }
    }
    shape(canvas, &region, &path, color);
}

/// Offset of everything tied to `anchor`, in pixels.
pub fn shift(page: &Layout, scroll: &Scroll, anchor: u32) -> (i32, i32) {
    match page.anchors[anchor as usize] {
        Anchor::Page => (-scroll.x, -scroll.y),
        Anchor::Fixed => (0, 0),
        Anchor::Sticky { parent, y, top, limit } => {
            let (dx, dy) = shift(page, scroll, parent);
            (dx, dy + (pixel(top) - (pixel(y) + dy)).clamp(0, pixel(limit)))
        }
        Anchor::Inner { parent, node, .. } => {
            let (dx, dy) = shift(page, scroll, parent);
            let (x, y) = scroll.inner.get(&node).copied().unwrap_or((0, 0));
            (dx - x, dy - y)
        }
    }
}

fn place(area: (i32, i32, i32, i32), by: (i32, i32)) -> Bounds {
    // Edges are rounded on their own, so neighbours share them.
    Bounds { x0: pixel(area.0) + by.0, y0: pixel(area.1) + by.1, x1: pixel(area.0.saturating_add(area.2)) + by.0, y1: pixel(area.1.saturating_add(area.3)) + by.1 }
}

/// The topmost element at a point of the window.
pub fn hit(page: &Layout, scroll: &Scroll, x: i32, y: i32) -> Option<usize> {
    let inside = |b: Bounds| x >= b.x0 && x < b.x1 && y >= b.y0 && y < b.y1;
    let seen = |hit: &Hit| {
        if !inside(place(hit.rect, shift(page, scroll, hit.anchor))) { return false; }
        let mut clip = hit.clip;
        while clip != 0 {
            let Clip { area, anchor, parent, .. } = page.clips[clip as usize];
            if !inside(place(area, shift(page, scroll, anchor))) { return false; }
            clip = parent;
        }
        true
    };
    page.hits.iter().rev().find(|hit| seen(hit)).map(|hit| hit.node)
}

/// The innermost box at a point that can still scroll by `(dx, dy)`.
pub fn scroller(page: &Layout, scroll: &Scroll, x: i32, y: i32, dx: i32, dy: i32) -> Option<(usize, i32, i32)> {
    page.anchors.iter().rev().find_map(|anchor| {
        let Anchor::Inner { parent, node, area, extent } = *anchor else { return None; };
        let b = place(area, shift(page, scroll, parent));
        if x < b.x0 || x >= b.x1 || y < b.y0 || y >= b.y1 { return None; }
        let (sx, sy) = scroll.inner.get(&node).copied().unwrap_or((0, 0));
        let nx = (sx + dx).clamp(0, pixel(extent.0 - area.2).max(0));
        let ny = (sy + dy).clamp(0, pixel(extent.1 - area.3).max(0));
        if (nx, ny) == (sx, sy) { None } else { Some((node, nx, ny)) }
    })
}

fn fill(canvas: &mut Canvas, region: &Region, area: Bounds, radii: &[i32; 4], color: u32) {
    let cut = area.cut(region.bounds);
    let plain = radii.iter().all(|radius| *radius <= 0) && region.round.is_empty();
    let reach = radii.iter().max().map_or(0, |radius| radius / PX + 1);
    for y in cut.y0..cut.y1 {
        let line = (y * canvas.width) as usize;
        let row = &mut canvas.pixels[line + cut.x0 as usize..line + cut.x1.max(cut.x0) as usize];
        // Rows between the corners need no coverage.
        if plain || (region.round.is_empty() && y >= area.y0 + reach && y < area.y1 - reach) {
            if color >> 24 == 255 { row.fill(color); } else { for pixel in row { blend(pixel, color, 255); } }
            continue;
        }
        for (x, pixel) in (cut.x0..).zip(row) { blend(pixel, color, corner_cover(area, radii, x, y) * region.cover(x, y) / 255); }
    }
}

fn stamp(canvas: &mut Canvas, region: &Region, mask: &Mask, x: i32, y: i32, color: u32) {
    let cut = Bounds { x0: x, y0: y, x1: x + mask.width, y1: y + mask.height }.cut(region.bounds);
    if cut.empty() { return; }
    for row in cut.y0..cut.y1 {
        let line = (row * canvas.width) as usize;
        let from = ((row - y) * mask.width) as usize;
        for column in cut.x0..cut.x1 {
            let mut cover = mask.coverage[from + (column - x) as usize] as u32;
            if cover == 0 { continue; }
            if !region.round.is_empty() { cover = cover * region.cover(column, row) / 255; }
            blend(&mut canvas.pixels[line + column as usize], color, cover);
        }
    }
}

fn shape(canvas: &mut Canvas, region: &Region, path: &Path, color: u32) {
    if let Some(mask) = path.fill(false, 4096) { stamp(canvas, region, &mask, mask.left, mask.top, color); }
}

fn border(canvas: &mut Canvas, region: &Region, area: Bounds, radii: &[i32; 4], borders: &[Border; 4], fade: &dyn Fn(u32) -> u32) {
    let widths = [0, 1, 2, 3].map(|side| pixel(borders[side].width));
    let color = |side: usize| fade(borders[side].color.unwrap_or(0));
    let same = (1..4).all(|side| borders[side].width == borders[0].width && borders[side].color == borders[0].color && borders[side].style == borders[0].style);
    let inner = Bounds { x0: area.x0 + widths[3], y0: area.y0 + widths[0], x1: area.x1 - widths[1], y1: area.y1 - widths[2] };
    let round = radii.iter().any(|radius| *radius > 0);
    if round {
        // The ring between two rounded boxes; every pixel takes the colour of
        // the nearest side.
        let inside = [(0, 3), (0, 1), (2, 1), (2, 3)].map(|(a, b): (usize, usize)| widths[a].max(widths[b]) * PX);
        let inner_radii = [0, 1, 2, 3].map(|corner| (radii[corner] - inside[corner]).max(0));
        let cut = area.cut(region.bounds);
        let reach = radii.iter().max().map_or(0, |radius| radius / PX + 1);
        for y in cut.y0..cut.y1 {
            let middle_row = y >= (inner.y0).max(area.y0 + reach) && y < (inner.y1).min(area.y1 - reach);
            let mut x = cut.x0;
            while x < cut.x1 {
                if middle_row && x >= inner.x0 && x < inner.x1 { x = inner.x1; continue; }
                let hole = if x >= inner.x0 && x < inner.x1 && y >= inner.y0 && y < inner.y1 { corner_cover(inner, &inner_radii, x, y) } else { 0 };
                let cover = corner_cover(area, radii, x, y) * (255 - hole) / 255;
                if cover > 0 {
                    let side = if same { 0 } else {
                        let distance = [(y - area.y0, widths[0]), (area.x1 - 1 - x, widths[1]), (area.y1 - 1 - y, widths[2]), (x - area.x0, widths[3])];
                        (0..4).filter(|side| widths[*side] > 0).min_by_key(|side| distance[*side].0 * 256 / distance[*side].1.max(1)).unwrap_or(0)
                    };
                    blend(&mut canvas.pixels[(y * canvas.width + x) as usize], color(side), cover * region.cover(x, y) / 255);
                }
                x += 1;
            }
        }
        return;
    }
    // Straight sides. Where two meet, the corner is cut diagonally.
    for side in 0..4 {
        let width = widths[side];
        let (paint, style) = (color(side), borders[side].style);
        if width <= 0 || paint >> 24 == 0 { continue; }
        let flat = side == 0 || side == 2;
        let strip = match side { 0 => Bounds { y1: inner.y0, ..area }, 1 => Bounds { x0: inner.x1, ..area }, 2 => Bounds { y0: inner.y1, ..area }, _ => Bounds { x1: inner.x0, ..area } };
        let cut = strip.cut(region.bounds);
        for y in cut.y0..cut.y1 { for x in cut.x0..cut.x1 {
            // Depth into this side and distance to the ends.
            let depth = match side { 0 => y - area.y0, 1 => area.x1 - 1 - x, 2 => area.y1 - 1 - y, _ => x - area.x0 };
            let (before, after, first, last) = if flat { (x - area.x0, area.x1 - 1 - x, widths[3], widths[1]) } else { (y - area.y0, area.y1 - 1 - y, widths[0], widths[2]) };
            if !same || style != BorderStyle::Solid || paint >> 24 != 255 {
                if first > 0 && before < first && (before * width < depth * first || (!flat && before * width == depth * first)) { continue; }
                if last > 0 && after < last && (after * width < depth * last || (!flat && after * width == depth * last)) { continue; }
            }
            let on = match style {
                BorderStyle::Dashed => before / (width * 3).max(3) % 2 == 0,
                BorderStyle::Dotted => before / width.max(1) % 2 == 0,
                BorderStyle::Double => width < 3 || depth < width.div_euclid(3) || depth >= width - width.div_euclid(3),
                _ => true,
            };
            if on { blend(&mut canvas.pixels[(y * canvas.width + x) as usize], paint, region.cover(x, y)); }
        } }
    }
}

/// 256 colours along a gradient line of `length` layout units.
fn ramp(stops: &[Stop], length: i32, fade: &dyn Fn(u32) -> u32) -> Vec<u32> {
    // Positions in 1/1000 of the line; unknown ones lie between known ones.
    let mut places: Vec<Option<i64>> = stops.iter().map(|stop| stop.at.map(|at| at.resolve(length) as i64 * 1000 / length.max(1) as i64)).collect();
    let count = places.len();
    if places[0].is_none() { places[0] = Some(0); }
    if places[count - 1].is_none() { places[count - 1] = Some(1000); }
    let mut index = 1;
    while index < count {
        if places[index].is_none() {
            let end = (index..count).find(|at| places[*at].is_some()).unwrap_or(count - 1);
            let (a, b) = (places[index - 1].unwrap_or(0), places[end].unwrap_or(1000));
            let steps = (end - index + 1) as i64;
            for (step, place) in places[index..end].iter_mut().enumerate() { *place = Some(a + (b - a) * (step as i64 + 1) / steps); }
            index = end;
        }
        let before = places[index - 1].unwrap_or(0);
        places[index] = places[index].map(|place| place.max(before));
        index += 1;
    }
    (0..256).map(|step| {
        let at = step * 1000 / 255;
        let next = places.iter().position(|place| place.unwrap_or(0) > at);
        fade(match next {
            Some(0) => stops[0].color,
            None => stops[count - 1].color,
            Some(next) => { let (a, b) = (places[next - 1].unwrap_or(0), places[next].unwrap_or(1)); mix(stops[next - 1].color, stops[next].color, ((at - a) * 1000 / (b - a).max(1)) as i32) }
        })
    }).collect()
}

#[allow(clippy::too_many_arguments)]
fn gradient(canvas: &mut Canvas, region: &Region, cut: Bounds, area: Bounds, radii: &[i32; 4], paint: &Paint, tile: Bounds, repeat: (bool, bool), fade: &dyn Fn(u32) -> u32) {
    let (w, h) = (tile.x1 - tile.x0, tile.y1 - tile.y0);
    if w <= 0 || h <= 0 { return; }
    let mut draw = |colors: &[u32], at: &dyn Fn(i32, i32) -> i32| {
        let round = radii.iter().any(|radius| *radius > 0) || !region.round.is_empty();
        for y in cut.y0..cut.y1 {
            let mut v = y - tile.y0;
            if v < 0 || v >= h { if !repeat.1 { continue; } v = v.rem_euclid(h); }
            for x in cut.x0..cut.x1 {
                let mut u = x - tile.x0;
                if u < 0 || u >= w { if !repeat.0 { continue; } u = u.rem_euclid(w); }
                let cover = if round { corner_cover(area, radii, x, y) * region.cover(x, y) / 255 } else { 255 };
                blend(&mut canvas.pixels[(y * canvas.width + x) as usize], colors[at(u, v).clamp(0, 255) as usize], cover);
            }
        }
    };
    match paint {
        Paint::Linear { x, y, corner, stops, repeat } => {
            if stops.is_empty() { return; }
            // Towards a corner the line is perpendicular to the other diagonal.
            let (mut dx, mut dy) = (*x as i64, *y as i64);
            if *corner { (dx, dy) = (dx.signum() * h as i64, dy.signum() * w as i64); let size = isqrt((dx * dx + dy * dy) as u64).max(1) as i64; (dx, dy) = (dx * 1024 / size, dy * 1024 / size); }
            let length = (w as i64 * dx.abs() + h as i64 * dy.abs()).max(1);
            if *repeat {
                // One period is as long as the last stop says.
                let line = (length / 1024) as i32 * PX;
                let period = stops.iter().filter_map(|stop| stop.at).map(|at| at.resolve(line)).max().unwrap_or(line).max(PX);
                let colors = ramp(&stops.iter().map(|stop| Stop { color: stop.color, at: stop.at.map(|at| super::css::Length { px: at.resolve(line), percent: 0 }) }).collect::<Vec<_>>(), period, fade);
                draw(&colors, &|u, v| {
                    let along = ((2 * u as i64 + 1 - w as i64) * dx + (2 * v as i64 + 1 - h as i64) * dy + length) * PX as i64 / 2048;
                    (along.rem_euclid(period as i64) * 256 / period as i64) as i32
                });
                return;
            }
            let colors = ramp(stops, (length / 1024) as i32 * PX, fade);
            draw(&colors, &|u, v| ((((2 * u as i64 + 1 - w as i64) * dx + (2 * v as i64 + 1 - h as i64) * dy + length) * 128) / length) as i32);
        }
        Paint::Radial { circle, x, y, stops } => {
            if stops.is_empty() { return; }
            let (cx, cy) = (x.resolve(w * PX) as i64 / PX as i64, y.resolve(h * PX) as i64 / PX as i64);
            // Reaches the farthest corner.
            let (fx, fy) = (cx.abs().max((w as i64 - cx).abs()).max(1), cy.abs().max((h as i64 - cy).abs()).max(1));
            let (rx, ry) = if *circle { let r = isqrt((fx * fx + fy * fy) as u64) as i64; (r, r) } else { (fx * 1448 / 1024, fy * 1448 / 1024) };
            let colors = ramp(stops, rx as i32 * PX, fade);
            draw(&colors, &|u, v| {
                let (a, b) = ((u as i64 - cx) * 4096 / rx.max(1), (v as i64 - cy) * 4096 / ry.max(1));
                (isqrt((a * a + b * b) as u64) / 16) as i32
            });
        }
        Paint::Url(_) => {}
    }
}

/// Coverage of a rounded box whose edge is softened over `blur` pixels.
fn soft_box(width: i32, height: i32, blur: i32, radii: &[i32; 4]) -> Mask {
    let (w, h) = (width + 2 * blur, height + 2 * blur);
    let bounds = Bounds { x0: blur, y0: blur, x1: blur + width, y1: blur + height };
    let mut cells = vec![0u8; (w * h) as usize];
    for y in bounds.y0..bounds.y1 { for x in bounds.x0..bounds.x1 { cells[(y * w + x) as usize] = corner_cover(bounds, radii, x, y) as u8; } }
    // Three box blurs come close to a Gaussian.
    let radius = blur / 3;
    if radius > 0 {
        let mut line = vec![0u8; w.max(h) as usize];
        let taps = 2 * radius as u32 + 1;
        let mut smooth = |start: usize, step: usize, count: i32| {
            for (index, value) in line[..count as usize].iter_mut().enumerate() { *value = cells[start + index * step]; }
            let get = |at: i32| if at < 0 || at >= count { 0 } else { line[at as usize] as u32 };
            let mut sum: u32 = (0..=radius).map(get).sum();
            for at in 0..count { cells[start + at as usize * step] = (sum / taps) as u8; sum = sum + get(at + radius + 1) - get(at - radius); }
        };
        for _ in 0..3 {
            for y in 0..h { smooth((y * w) as usize, 1, w); }
            for x in 0..w { smooth(x as usize, w as usize, h); }
        }
    }
    Mask { left: 0, top: 0, width: w, height: h, coverage: cells }
}

/// Scale a picture: average when it shrinks, interpolate when it grows.
pub fn resample(image: &Image, width: i32, height: i32) -> Image {
    let (width, height) = (width.max(1) as usize, height.max(1) as usize);
    let (sw, sh) = (image.width as usize, image.height as usize);
    // Weights are 1/256 and the sums stay below 2^32 in every channel.
    let axis = |from: usize, to: usize| -> Vec<(usize, Vec<u32>)> {
        (0..to).map(|at| {
            if from > to {
                let (start, end) = (at * from * 256 / to, (at + 1) * from * 256 / to);
                let first = start / 256;
                let last = (end - 1) / 256;
                let total = (end - start) as u64;
                (first, (first..=last).map(|index| { let (a, b) = (start.max(index * 256), end.min(index * 256 + 256)); ((b - a) as u64 * 65536 / total) as u32 }).collect())
            } else {
                let center = ((2 * at + 1) * from * 128 / to) as i64 - 128;
                let center = center.clamp(0, (from as i64 - 1) * 256);
                let part = (center & 255) as u32;
                let first = (center >> 8) as usize;
                (first, if part == 0 || first + 1 >= from { vec![65536] } else { vec![65536 - part * 256, part * 256] })
            }
        }).collect()
    };
    let (columns, rows) = (axis(sw, width), axis(sh, height));
    let mut pixels = Vec::with_capacity(width * height);
    // Horizontal pass per source row, kept only while a target row needs it.
    let mut cache: Vec<(usize, Vec<[u32; 4]>)> = Vec::new();
    let opaque = image.pixels.iter().all(|pixel| pixel >> 24 == 255);
    for (first, weights) in &rows {
        cache.retain(|entry| entry.0 >= *first);
        for index in *first..first + weights.len() {
            if cache.iter().any(|entry| entry.0 == index) { continue; }
            let source = &image.pixels[index * sw..(index + 1) * sw];
            let line = columns.iter().map(|(start, weights)| {
                let mut sum = [0u64; 4];
                for (pixel, weight) in source[*start..].iter().zip(weights) {
                    let alpha = (pixel >> 24) as u64;
                    let weight = *weight as u64;
                    sum[0] += alpha * weight;
                    let scale = if opaque { weight * 255 } else { weight * alpha };
                    for (channel, shift) in [(1, 16), (2, 8), (3, 0)] { sum[channel] += ((pixel >> shift) & 255) as u64 * scale; }
                }
                // Colours are weighted by alpha here: value * alpha / 255, 8.8.
                [(sum[0] >> 8) as u32, (sum[1] / 65280) as u32, (sum[2] / 65280) as u32, (sum[3] / 65280) as u32]
            }).collect();
            cache.push((index, line));
        }
        for x in 0..width {
            let mut sum = [0u64; 4];
            for (offset, weight) in weights.iter().enumerate() {
                if let Some((_, line)) = cache.iter().find(|entry| entry.0 == first + offset) { for channel in 0..4 { sum[channel] += line[x][channel] as u64 * *weight as u64; } }
            }
            let alpha = ((sum[0] + (1 << 23)) >> 24).min(255) as u32;
            let color = |channel: usize| if sum[0] == 0 { 0 } else { (sum[channel] * 255 / sum[0]).min(255) as u32 };
            pixels.push(alpha << 24 | color(1) << 16 | color(2) << 8 | color(3));
        }
    }
    Image { width: width as u32, height: height as u32, pixels }
}

/// A video frame, scaled without a cache and centred with its proportions.
fn video(canvas: &mut Canvas, region: &Region, area: Bounds, frame: &Image) {
    let (w, h) = ((area.x1 - area.x0) as i64, (area.y1 - area.y0) as i64);
    let (fw, fh) = (frame.width as i64, frame.height as i64);
    if fw == 0 || fh == 0 { return; }
    let (tw, th) = if w * fh <= h * fw { (w, w * fh / fw) } else { (h * fw / fh, h) };
    let (x0, y0) = (area.x0 + ((w - tw) / 2) as i32, area.y0 + ((h - th) / 2) as i32);
    let cut = Bounds { x0, y0, x1: x0 + tw as i32, y1: y0 + th as i32 }.cut(region.bounds);
    if cut.empty() { return; }
    // Source columns in 1/256, so a row needs no division.
    let (step_x, step_y) = (fw * 65536 / tw.max(1), fh * 65536 / th.max(1));
    for y in cut.y0..cut.y1 {
        let v = ((y - y0) as i64 * step_y >> 16).min(fh - 1) as usize;
        let row = &frame.pixels[v * fw as usize..(v + 1) * fw as usize];
        let line = (y * canvas.width) as usize;
        let mut u = (cut.x0 - x0) as i64 * step_x;
        for x in cut.x0..cut.x1 {
            let color = row[((u >> 16) as usize).min(fw as usize - 1)];
            if region.round.is_empty() { canvas.pixels[line + x as usize] = color | 0xFF00_0000; } else { blend(&mut canvas.pixels[line + x as usize], color | 0xFF00_0000, region.cover(x, y)); }
            u += step_x;
        }
    }
}
