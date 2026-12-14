//! ANGEL GFX — a compositor on top of the GOP framebuffer.
//!
//! Nothing in the frame path paints the display directly any more. A frame is
//! composed into a back buffer in the kernel heap and presented once, and only
//! the rectangles that changed travel to the framebuffer.
//!
//! The model:
//!
//!   * a *surface* is an ARGB pixel buffer with straight (non-premultiplied)
//!     alpha, a position, a size, a z-order, an opacity and a clip rectangle,
//!   * the compositor keeps the surfaces sorted by z-order and blends them back
//!     to front over the background colour,
//!   * a surface reports the rectangle it changed; the compositor unions those
//!     rectangles into the frame damage and presents only that,
//!   * blending is integer only, so there is no floating point in the frame
//!     path, and an opaque pixel is copied instead of blended.
//!
//! Frame time is measured with the TSC the kernel already calibrates
//! (`cpu::info().tsc_hz`), never with a made-up number.
//!
//! Everything except the `platform` module is free of kernel dependencies and is
//! therefore compiled and tested on the host (`tests/gfx.rs`).

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

/// Damage rectangles kept per frame. Eight is enough for a cursor, a panel and
/// a handful of window moves; when the list is full the cheapest neighbour is
/// merged, so an overflow widens the damage instead of losing it.
pub const MAX_DAMAGE: usize = 8;

/// Surfaces the compositor accepts. A surface past this limit is refused.
pub const MAX_SURFACES: usize = 16;

/// Largest back buffer the compositor will allocate (4096x2304 at 32 bpp).
pub const MAX_PIXELS: i64 = 4096 * 2304;

/// Alpha value of a fully opaque pixel.
pub const OPAQUE: u8 = 255;

/// Desktop background colour behind every surface.
pub const BACKGROUND: u32 = 0xFF10_1418;

/// Colour of the test panel: half-transparent steel blue.
pub const PANEL_COLOR: u32 = 0x803A_6EA5;

/// TSC frequency in Hz, set from the calibrated value at boot. Zero means the
/// clock is unknown and every reported time is zero rather than a guess.
static TSC_HZ: AtomicU64 = AtomicU64::new(0);

pub fn set_tsc_hz(hz: u64) {
    TSC_HZ.store(hz, Ordering::Relaxed);
}

pub fn tsc_hz() -> u64 {
    TSC_HZ.load(Ordering::Relaxed)
}

/// Read the time-stamp counter. The fence keeps the two reads around the work
/// in program order, which is all the measurement needs.
pub fn now_cycles() -> u64 {
    // SAFETY: RDTSC is available on every x86-64 CPU the kernel supports and
    // reads no memory.
    unsafe {
        core::arch::x86_64::_mm_lfence();
        let now = core::arch::x86_64::_rdtsc();
        core::arch::x86_64::_mm_lfence();
        now
    }
}

/// Convert a cycle count to microseconds with the calibrated TSC frequency.
pub fn cycles_to_us(cycles: u64) -> u64 {
    let hz = tsc_hz();
    if hz == 0 {
        return 0;
    }
    ((cycles as u128 * 1_000_000) / hz as u128) as u64
}

// ---------------------------------------------------------------------------
// Rectangles
// ---------------------------------------------------------------------------

/// An axis-aligned rectangle in screen space, in pixels.
///
/// Coordinates are signed so a surface may sit partly off-screen; an
/// intersection that leaves nothing produces a rectangle with a zero or
/// negative size, which [`Rect::is_empty`] reports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub const EMPTY: Rect = Rect { x: 0, y: 0, width: 0, height: 0 };

    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect { x, y, width, height }
    }

    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn is_empty(&self) -> bool {
        self.width <= 0 || self.height <= 0
    }

    pub const fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            self.width as i64 * self.height as i64
        }
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        !self.is_empty() && x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// True when `other` covers no pixel outside `self`.
    pub fn contains_rect(&self, other: &Rect) -> bool {
        if other.is_empty() {
            return true;
        }
        !self.is_empty()
            && other.x >= self.x
            && other.y >= self.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    /// Smallest rectangle that covers both. An empty operand is ignored, so the
    /// union never grows because of a rectangle nobody drew.
    pub fn union(&self, other: &Rect) -> Rect {
        if self.is_empty() {
            return *other;
        }
        if other.is_empty() {
            return *self;
        }
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = self.right().max(other.right());
        let bottom = self.bottom().max(other.bottom());
        Rect::new(x, y, right - x, bottom - y)
    }

    /// Overlap of two rectangles. An empty result is possible and legal.
    pub fn intersect(&self, other: &Rect) -> Rect {
        if self.is_empty() || other.is_empty() {
            return Rect::EMPTY;
        }
        let x = self.x.max(other.x);
        let y = self.y.max(other.y);
        let right = self.right().min(other.right());
        let bottom = self.bottom().min(other.bottom());
        if right <= x || bottom <= y {
            return Rect::EMPTY;
        }
        Rect::new(x, y, right - x, bottom - y)
    }

    pub fn translate(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.x.saturating_add(dx), self.y.saturating_add(dy), self.width, self.height)
    }
}

// ---------------------------------------------------------------------------
// Damage tracking
// ---------------------------------------------------------------------------

/// The rectangles a frame has to repaint.
///
/// Two rectangles become one when their union costs no more pixels than keeping
/// them apart. Overlapping and touching rectangles always satisfy that, so a
/// merge never hides work: it only trades a cheaper second rectangle for a
/// slightly larger one.
#[derive(Clone, Copy)]
pub struct Damage {
    rects: [Rect; MAX_DAMAGE],
    len: usize,
    merges: u64,
}

impl Damage {
    pub const fn new() -> Damage {
        Damage { rects: [Rect::EMPTY; MAX_DAMAGE], len: 0, merges: 0 }
    }

    pub fn clear(&mut self) {
        self.len = 0;
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn rects(&self) -> &[Rect] {
        &self.rects[..self.len]
    }

    /// Number of rectangles folded into a neighbour since the last clear.
    pub fn merges(&self) -> u64 {
        self.merges
    }

    pub fn add(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        for index in 0..self.len {
            let existing = self.rects[index];
            if existing.contains_rect(&rect) {
                return;
            }
            if rect.contains_rect(&existing) {
                self.rects[index] = rect;
                return;
            }
        }
        for index in 0..self.len {
            let existing = self.rects[index];
            let union = existing.union(&rect);
            if union.area() <= existing.area() + rect.area() {
                self.rects[index] = union;
                self.merges += 1;
                return;
            }
        }
        if self.len < MAX_DAMAGE {
            self.rects[self.len] = rect;
            self.len += 1;
            return;
        }
        // Full list: fold the new rectangle into the neighbour that grows the
        // least. Losing damage would leave stale pixels, so it is never dropped.
        let mut best = 0;
        let mut best_extra = i64::MAX;
        for index in 0..self.len {
            let extra = self.rects[index].union(&rect).area() - self.rects[index].area();
            if extra < best_extra {
                best_extra = extra;
                best = index;
            }
        }
        self.rects[best] = self.rects[best].union(&rect);
        self.merges += 1;
    }

    /// Bounding box of the whole list; used for reporting, never for presenting.
    pub fn bounds(&self) -> Rect {
        let mut bounds = Rect::EMPTY;
        for index in 0..self.len {
            bounds = bounds.union(&self.rects[index]);
        }
        bounds
    }

    pub fn area(&self) -> i64 {
        let mut total = 0;
        for index in 0..self.len {
            total += self.rects[index].area();
        }
        total
    }
}

// ---------------------------------------------------------------------------
// Blending
// ---------------------------------------------------------------------------

/// `value / 255` rounded to nearest for `value <= 65025`.
///
/// The shift form is exact for that range, which is every channel product a
/// blend can produce, and it is a few integer instructions. `tests/gfx.rs`
/// compares it against the long division for every possible input.
#[inline]
pub fn div255(value: u32) -> u32 {
    let shifted = value + 128;
    (shifted + (shifted >> 8)) >> 8
}

/// Scale two 8-bit factors: `a * b / 255`.
#[inline]
pub fn mul255(a: u8, b: u8) -> u8 {
    div255(a as u32 * b as u32) as u8
}

/// Blend `src` with an explicit alpha over an opaque `dst`.
///
/// Straight alpha: `out = src * a + dst * (1 - a)`, integer only. The result is
/// opaque because the back buffer is. `alpha == 0` keeps the destination and
/// `alpha >= 255` replaces it, which is the opaque fast path: an opaque surface
/// is a copy, not a multiply.
#[inline]
pub fn blend_with(dst: u32, src: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return dst;
    }
    if alpha >= OPAQUE {
        return src;
    }
    let a = alpha as u32;
    let inverse = 255 - a;
    let red = div255(((src >> 16) & 0xFF) * a + ((dst >> 16) & 0xFF) * inverse);
    let green = div255(((src >> 8) & 0xFF) * a + ((dst >> 8) & 0xFF) * inverse);
    let blue = div255((src & 0xFF) * a + (dst & 0xFF) * inverse);
    0xFF00_0000 | (red << 16) | (green << 8) | blue
}

/// Blend one source pixel over an opaque destination pixel.
#[inline]
pub fn blend(dst: u32, src: u32) -> u32 {
    blend_with(dst, src, (src >> 24) as u8)
}

/// Blend a source pixel with the surface opacity folded into its alpha.
#[inline]
pub fn blend_opacity(dst: u32, src: u32, opacity: u8) -> u32 {
    if opacity >= OPAQUE {
        return blend(dst, src);
    }
    let alpha = mul255((src >> 24) as u8, opacity);
    blend_with(dst, src, alpha)
}

/// Integer division rounded to nearest. Used only on the rare path where two
/// partly transparent pixels meet, never inside the per-frame blend.
#[inline]
fn div_round(value: u32, divisor: u32) -> u32 {
    if divisor == 0 {
        return 0;
    }
    (value + divisor / 2) / divisor
}

/// Compose `src` over `dst` when both carry straight alpha.
///
/// This is the operator a surface uses while it is being painted, because a
/// surface keeps its own transparency: painting `0x803A6EA5` onto an empty
/// surface leaves `0x803A6EA5`, not an opaque pixel. The frame path never needs
/// it, because the back buffer is opaque and [`blend_with`] can drop the alpha
/// arithmetic there.
#[inline]
pub fn blend_over(dst: u32, src: u32) -> u32 {
    let sa = (src >> 24) as u32;
    if sa == 0 {
        return dst;
    }
    let da = (dst >> 24) as u32;
    if sa >= 255 || da == 0 {
        return src;
    }
    let rest = 255 - sa;
    // Weight of the destination in the result: `da * (1 - sa)` scaled back to
    // 0..=255, so each channel product stays an ordinary 8x8 multiply.
    let keep = div255(da * rest);
    let out_alpha = sa + keep;
    let red = div_round((((src >> 16) & 0xFF) * sa) + ((dst >> 16) & 0xFF) * keep, out_alpha);
    let green = div_round((((src >> 8) & 0xFF) * sa) + ((dst >> 8) & 0xFF) * keep, out_alpha);
    let blue = div_round((src & 0xFF) * sa + (dst & 0xFF) * keep, out_alpha);
    (out_alpha.min(255) << 24) | (red.min(255) << 16) | (green.min(255) << 8) | blue.min(255)
}

// ---------------------------------------------------------------------------
// Surfaces
// ---------------------------------------------------------------------------

/// One ARGB pixel buffer with a position, a z-order, an opacity and a clip.
///
/// Pixels are `0xAARRGGBB` with straight alpha. `clip` is in screen space and is
/// intersected with the surface bounds and the frame damage before anything is
/// written, so a surface can never draw outside its own rectangle.
pub struct Surface {
    pub id: u32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub opacity: u8,
    pub clip: Rect,
    pub visible: bool,
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
    /// Rectangle used by the last composed frame, in screen space.
    last_rect: Rect,
    /// Rectangle changed since the last frame, in surface space.
    pending: Rect,
}

impl Surface {
    fn new(id: u32, width: i32, height: i32) -> Option<Surface> {
        let count = (width as i64).checked_mul(height as i64)?;
        if count <= 0 || count > MAX_PIXELS {
            return None;
        }
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(count as usize).is_err() {
            return None;
        }
        pixels.resize(count as usize, 0);
        Some(Surface {
            id,
            x: 0,
            y: 0,
            z: 0,
            opacity: OPAQUE,
            clip: Rect::new(0, 0, i32::MAX, i32::MAX),
            visible: true,
            width,
            height,
            pixels,
            last_rect: Rect::EMPTY,
            pending: Rect::EMPTY,
        })
    }

    /// Screen-space bounds of the surface, before the clip.
    pub fn bounds(&self) -> Rect {
        Rect::new(self.x, self.y, self.width, self.height)
    }

    /// Screen-space area the surface may write: bounds intersected with the clip.
    pub fn visible_rect(&self) -> Rect {
        self.bounds().intersect(&self.clip)
    }

    /// Rectangle changed since the last composed frame, in screen space.
    pub fn pending_rect(&self) -> Rect {
        self.pending.translate(self.x, self.y).intersect(&self.bounds())
    }

    /// Mark a surface-space rectangle as changed. Only this rectangle is
    /// repainted on the next frame.
    pub fn invalidate(&mut self, rect: Rect) {
        let inside = Rect::new(0, 0, self.width, self.height).intersect(&rect);
        self.pending = self.pending.union(&inside);
    }

    pub fn invalidate_all(&mut self) {
        self.pending = Rect::new(0, 0, self.width, self.height);
    }

    /// Move the surface. The destination is damaged on the next frame; the
    /// compositor adds the area left behind by itself.
    pub fn move_to(&mut self, x: i32, y: i32) {
        self.x = x;
        self.y = y;
        self.invalidate_all();
    }

    pub fn set_opacity(&mut self, opacity: u8) {
        self.opacity = opacity;
        self.invalidate_all();
    }

    /// Read a surface pixel. Out-of-range reads return transparent black.
    #[inline]
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        self.pixels[y as usize * self.width as usize + x as usize]
    }

    /// Write one pixel through the same clip the compose pass uses, and report
    /// the change as damage.
    pub fn put(&mut self, x: i32, y: i32, pixel: u32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let index = y as usize * self.width as usize + x as usize;
        self.pixels[index] = pixel;
        self.invalidate(Rect::new(x, y, 1, 1));
    }

    /// Fill a rectangle with a colour, alpha-blending into the surface pixels.
    /// The rectangle is clipped to the surface; the changed area is returned in
    /// surface space and recorded as damage.
    pub fn fill_rect(&mut self, rect: Rect, color: u32) -> Rect {
        let target = Rect::new(0, 0, self.width, self.height).intersect(&rect);
        if target.is_empty() {
            return Rect::EMPTY;
        }
        for y in target.y..target.bottom() {
            let row = y as usize * self.width as usize;
            for x in target.x..target.right() {
                let index = row + x as usize;
                self.pixels[index] = blend_over(self.pixels[index], color);
            }
        }
        self.invalidate(target);
        target
    }

    /// Fill a rectangle with rounded corners.
    ///
    /// Pixels outside the rounded shape are untouched, so the corners show what
    /// is below the surface. Edge pixels are anti-aliased with 16 samples, and
    /// the colour is blended into the surface, so a half-transparent panel comes
    /// out half-transparent at the edges as well.
    ///
    /// `radius` is clamped to half the shorter side. The returned rectangle is
    /// the changed area in surface space.
    pub fn fill_round_rect(&mut self, rect: Rect, radius: i32, color: u32) -> Rect {
        let target = Rect::new(0, 0, self.width, self.height).intersect(&rect);
        if target.is_empty() {
            return Rect::EMPTY;
        }
        let radius = radius
            .max(0)
            .min(target.width / 2)
            .min(target.height / 2);
        if radius == 0 {
            return self.fill_rect(target, color);
        }
        let left = target.x;
        let top = target.y;
        let right = target.right();
        let bottom = target.bottom();
        for y in top..bottom {
            let row = y as usize * self.width as usize;
            for x in left..right {
                let coverage = round_rect_coverage(x, y, left, top, right, bottom, radius);
                if coverage == 0 {
                    continue;
                }
                let index = row + x as usize;
                if coverage >= 255 {
                    self.pixels[index] = blend_over(self.pixels[index], color);
                } else {
                    let alpha = mul255((color >> 24) as u8, coverage as u8);
                    let scaled = (color & 0x00FF_FFFF) | ((alpha as u32) << 24);
                    self.pixels[index] = blend_over(self.pixels[index], scaled);
                }
            }
        }
        self.invalidate(target);
        target
    }
}

/// Coverage of one pixel by a rounded rectangle, 0..=255.
///
/// The pixel is sampled on a 4x4 grid. A pixel in the straight part of an edge
/// is fully covered without sampling; only the four corner squares are sampled.
fn round_rect_coverage(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    radius: i32,
) -> u32 {
    if x < left || x >= right || y < top || y >= bottom {
        return 0;
    }
    let inner_left = left + radius;
    let inner_right = right - radius;
    let inner_top = top + radius;
    let inner_bottom = bottom - radius;
    if (x >= inner_left && x < inner_right) || (y >= inner_top && y < inner_bottom) {
        return 255;
    }
    // Corner square: sample the corner circle.
    let centre_x = if x < inner_left { inner_left } else { inner_right };
    let centre_y = if y < inner_top { inner_top } else { inner_bottom };
    let radius_squared = (radius * radius) as i64;
    let mut hits = 0u32;
    for sample_y in 0..4 {
        for sample_x in 0..4 {
            // Sample positions relative to the corner centre, scaled by 8 so a
            // quarter-pixel grid stays integer.
            let dx = (x * 8 + sample_x * 2 + 1) - centre_x * 8;
            let dy = (y * 8 + sample_y * 2 + 1) - centre_y * 8;
            if (dx * dx + dy * dy) as i64 <= radius_squared * 64 {
                hits += 1;
            }
        }
    }
    hits * 255 / 16
}

// ---------------------------------------------------------------------------
// Compositor
// ---------------------------------------------------------------------------

/// Counters for one compositor. Every number comes from a real frame.
#[derive(Clone, Copy, Default)]
pub struct FrameStats {
    pub frames: u64,
    pub idle_frames: u64,
    pub rects_presented: u64,
    pub composed_pixels: u64,
    pub presented_pixels: u64,
    pub damage_merges: u64,
    pub compose_us_last: u64,
    pub present_us_last: u64,
    pub compose_us_total: u64,
    pub present_us_total: u64,
}

/// The compositor: back buffer, surfaces, damage and frame budget.
pub struct Compositor {
    width: i32,
    height: i32,
    stride: i32,
    background: u32,
    back: Vec<u32>,
    surfaces: Vec<Surface>,
    damage: Damage,
    cursor_surface: Option<u32>,
    cursor_damage: Rect,
    cursor_x: i32,
    cursor_y: i32,
    next_id: u32,
    force_full: bool,
    target: Option<Framebuffer>,
    stats: FrameStats,
}

/// The presented surface: address, row stride and GOP pixel format.
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base: u64,
    pub stride: i32,
    pub format: u32,
}

const CURSOR_WIDTH: i32 = 12;
const CURSOR_HEIGHT: i32 = 19;

/// Arrow cursor, 12x19, straight alpha. Rows are read top down; a set bit is an
/// opaque pixel. There is no pointer driver yet, so the shell moves it through
/// the test hook `gfx move`.
const CURSOR_MASK: [u16; CURSOR_HEIGHT as usize] = [
    0b1000_0000_0000,
    0b1100_0000_0000,
    0b1110_0000_0000,
    0b1111_0000_0000,
    0b1111_1000_0000,
    0b1111_1100_0000,
    0b1111_1110_0000,
    0b1111_1111_0000,
    0b1111_1111_1000,
    0b1111_1111_1100,
    0b1111_1110_0000,
    0b1110_1110_0000,
    0b1100_0111_0000,
    0b0000_0111_0000,
    0b0000_0011_1000,
    0b0000_0011_1000,
    0b0000_0001_1000,
    0b0000_0001_1000,
    0b0000_0000_0000,
];

impl Compositor {
    /// Allocate a back buffer with the geometry of the display.
    ///
    /// Returns `None` when the geometry is impossible or the heap refuses the
    /// buffer; the caller keeps the direct console path in that case.
    pub fn new(width: i32, height: i32, background: u32) -> Option<Compositor> {
        if width <= 0 || height <= 0 {
            return None;
        }
        let pixels = (width as i64).checked_mul(height as i64)?;
        if pixels > MAX_PIXELS {
            return None;
        }
        let mut back = Vec::new();
        if back.try_reserve_exact(pixels as usize).is_err() {
            return None;
        }
        back.resize(pixels as usize, background);
        Some(Compositor {
            width,
            height,
            stride: width,
            background,
            back,
            surfaces: Vec::new(),
            damage: Damage::new(),
            cursor_surface: None,
            cursor_damage: Rect::EMPTY,
            cursor_x: 0,
            cursor_y: 0,
            next_id: 1,
            force_full: true,
            target: None,
            stats: FrameStats::default(),
        })
    }

    pub fn width(&self) -> i32 {
        self.width
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    pub fn background(&self) -> u32 {
        self.background
    }

    /// Bytes held by the back buffer.
    pub fn back_buffer_bytes(&self) -> usize {
        self.back.len() * core::mem::size_of::<u32>()
    }

    pub fn stats(&self) -> FrameStats {
        self.stats
    }

    pub fn damage(&self) -> &Damage {
        &self.damage
    }

    pub fn surfaces(&self) -> &[Surface] {
        &self.surfaces
    }

    pub fn attach(&mut self, target: Framebuffer) {
        self.target = Some(target);
        self.force_full = true;
    }

    pub fn target(&self) -> Option<Framebuffer> {
        self.target
    }

    /// Create a surface and return its id.
    pub fn add_surface(&mut self, width: i32, height: i32) -> Option<u32> {
        if self.surfaces.len() >= MAX_SURFACES {
            return None;
        }
        let id = self.next_id;
        let surface = Surface::new(id, width, height)?;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.surfaces.push(surface);
        Some(id)
    }

    pub fn remove_surface(&mut self, id: u32) -> bool {
        if let Some(index) = self.surfaces.iter().position(|surface| surface.id == id) {
            let removed = self.surfaces.remove(index);
            self.damage.add(removed.last_rect);
            if self.cursor_surface == Some(id) {
                self.cursor_surface = None;
            }
            return true;
        }
        false
    }

    pub fn surface(&self, id: u32) -> Option<&Surface> {
        self.surfaces.iter().find(|surface| surface.id == id)
    }

    pub fn surface_mut(&mut self, id: u32) -> Option<&mut Surface> {
        self.surfaces.iter_mut().find(|surface| surface.id == id)
    }

    /// Sort the surface list by z-order, back to front. Equal z keeps the order
    /// the surfaces were added in, so a composition is reproducible.
    pub fn sort_surfaces(&mut self) {
        self.surfaces.sort_by(|a, b| a.z.cmp(&b.z));
    }

    /// Add the topmost cursor surface. The cursor is a normal surface; it only
    /// has a fixed bitmap, the highest z-order and a small damage rectangle.
    pub fn add_cursor(&mut self, x: i32, y: i32) -> Option<u32> {
        let id = self.add_surface(CURSOR_WIDTH, CURSOR_HEIGHT)?;
        let surface = self.surface_mut(id)?;
        surface.z = i32::MAX;
        surface.opacity = OPAQUE;
        for (row, bits) in CURSOR_MASK.iter().enumerate() {
            for column in 0..CURSOR_WIDTH {
                if bits & (1 << (CURSOR_WIDTH - 1 - column)) != 0 {
                    surface.put(column, row as i32, 0xFFFF_FFFF);
                }
            }
        }
        surface.x = x;
        surface.y = y;
        surface.invalidate_all();
        self.cursor_surface = Some(id);
        self.cursor_x = x;
        self.cursor_y = y;
        Some(id)
    }

    pub fn cursor(&self) -> (i32, i32) {
        (self.cursor_x, self.cursor_y)
    }

    /// Rectangle the last cursor move damaged, in screen space.
    pub fn cursor_damage(&self) -> Rect {
        self.cursor_damage
    }

    /// Move the cursor by a delta. Only the area it leaves and the area it
    /// covers are damaged, which is the point of the whole damage pass.
    pub fn move_cursor(&mut self, dx: i32, dy: i32) -> bool {
        let Some(id) = self.cursor_surface else {
            return false;
        };
        let old = self
            .surface(id)
            .map(|surface| surface.last_rect.union(&surface.bounds()))
            .unwrap_or(Rect::EMPTY);
        let new_x = (self.cursor_x + dx).clamp(0, (self.width - CURSOR_WIDTH).max(0));
        let new_y = (self.cursor_y + dy).clamp(0, (self.height - CURSOR_HEIGHT).max(0));
        let new = Rect::new(new_x, new_y, CURSOR_WIDTH, CURSOR_HEIGHT);
        if let Some(surface) = self.surface_mut(id) {
            surface.x = new_x;
            surface.y = new_y;
            surface.invalidate_all();
        } else {
            return false;
        }
        self.cursor_x = new_x;
        self.cursor_y = new_y;
        self.cursor_damage = old.union(&new).intersect(&self.bounds());
        true
    }

    /// Collect the damage of one frame: what every surface changed plus the
    /// area a moved surface left behind.
    fn collect_damage(&mut self) {
        if self.force_full {
            self.damage.add(self.bounds());
            self.force_full = false;
        }
        let bounds = self.bounds();
        for index in 0..self.surfaces.len() {
            let surface = &mut self.surfaces[index];
            let current = surface.visible_rect();
            if !surface.visible {
                if !surface.last_rect.is_empty() {
                    self.damage.add(surface.last_rect);
                    surface.last_rect = Rect::EMPTY;
                }
                surface.pending = Rect::EMPTY;
                continue;
            }
            if current != surface.last_rect {
                self.damage.add(current.union(&surface.last_rect).intersect(&bounds));
                surface.last_rect = current;
            }
            let pending = surface.pending_rect();
            if !pending.is_empty() {
                self.damage.add(pending.intersect(&bounds));
                surface.pending = Rect::EMPTY;
            }
        }
    }

    /// Compose one frame into the back buffer.
    ///
    /// Returns the number of pixels composed, zero when nothing changed. The
    /// damage list is left in place for [`Compositor::present`].
    pub fn compose(&mut self) -> i64 {
        let start = now_cycles();
        self.damage.clear();
        self.collect_damage();
        if self.damage.is_empty() {
            self.stats.idle_frames += 1;
            self.stats.compose_us_last = 0;
            return 0;
        }
        self.sort_surfaces();

        let mut rects = [Rect::EMPTY; MAX_DAMAGE];
        let count = self.damage.len();
        for index in 0..count {
            rects[index] = self.damage.rects()[index].intersect(&self.bounds());
        }

        let mut composed = 0i64;
        let stride = self.stride;
        for rect in rects.iter().take(count) {
            if rect.is_empty() {
                continue;
            }
            for y in rect.y..rect.bottom() {
                let row = y as usize * stride as usize;
                for pixel in &mut self.back[row + rect.x as usize..row + rect.right() as usize] {
                    *pixel = self.background;
                }
            }
            composed += rect.area();
            for surface in self.surfaces.iter() {
                if !surface.visible {
                    continue;
                }
                compose_surface(&mut self.back, stride, *rect, surface);
            }
        }

        self.stats.frames += 1;
        self.stats.composed_pixels += composed as u64;
        self.stats.damage_merges = self.damage.merges();
        let elapsed = now_cycles().saturating_sub(start);
        self.stats.compose_us_last = cycles_to_us(elapsed);
        self.stats.compose_us_total += self.stats.compose_us_last;
        composed
    }

    /// Copy the damaged rectangles to the framebuffer and measure the copy.
    ///
    /// Returns the number of pixels written. Nothing is written when the frame
    /// is unchanged, so an idle frame costs no bus traffic at all.
    pub fn present(&mut self) -> i64 {
        let Some(target) = self.target else {
            return 0;
        };
        let start = now_cycles();
        let mut written = 0i64;
        let mut rects = 0u64;
        let stride = self.stride;
        let count = self.damage.len();
        for index in 0..count {
            let rect = self.damage.rects()[index].intersect(&self.bounds());
            if rect.is_empty() {
                continue;
            }
            rects += 1;
            for y in rect.y..rect.bottom() {
                let source_row = y as usize * stride as usize;
                let destination_row = target.base + (y as u64 * target.stride as u64) * 4;
                for x in rect.x..rect.right() {
                    let pixel = self.back[source_row + x as usize];
                    let encoded = encode_pixel(target.format, pixel);
                    let address = destination_row + x as u64 * 4;
                    // SAFETY: the base and stride come from the validated GOP
                    // surface; the rectangle is clipped to the screen above.
                    unsafe {
                        core::ptr::write_volatile(address as *mut u32, encoded);
                    }
                }
                written += rect.width as i64;
            }
        }
        let elapsed = now_cycles().saturating_sub(start);
        self.stats.present_us_last = cycles_to_us(elapsed);
        self.stats.present_us_total += self.stats.present_us_last;
        self.stats.presented_pixels += written as u64;
        self.stats.rects_presented += rects;
        written
    }

    /// Compose and present one frame. This is the only path to the display.
    pub fn frame(&mut self) -> i64 {
        let composed = self.compose();
        if composed == 0 {
            return 0;
        }
        self.present()
    }

    /// Request a complete frame next time. Used after a compose that was never
    /// presented, so the first present is not limited to stale damage.
    pub fn invalidate_all(&mut self) {
        self.force_full = true;
    }

    /// Read a pixel from the back buffer.
    pub fn back_pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        Some(self.back[y as usize * self.stride as usize + x as usize])
    }
}

fn compose_surface(back: &mut [u32], stride: i32, damage: Rect, surface: &Surface) {
    let target = surface.bounds().intersect(&surface.clip).intersect(&damage);
    if target.is_empty() || surface.opacity == 0 {
        return;
    }
    let opacity = surface.opacity;
    // The opaque fast path: a surface with full opacity and a fully opaque
    // source pixel is a copy. The alpha byte decides per pixel, so a surface
    // that is opaque everywhere still costs only a compare per pixel.
    let all_opaque = opacity >= OPAQUE;
    for y in target.y..target.bottom() {
        let source_row = (y - surface.y) as usize * surface.width as usize;
        let destination_row = y as usize * stride as usize;
        for x in target.x..target.right() {
            let source = surface.pixels[source_row + (x - surface.x) as usize];
            let index = destination_row + x as usize;
            if all_opaque && source >> 24 == OPAQUE as u32 {
                back[index] = source;
            } else {
                back[index] = blend_opacity(back[index], source, opacity);
            }
        }
    }
}

/// Convert a `0x00RRGGBB` pixel into the GOP memory layout.
///
/// Format 0 stores R, G, B in memory order, which on a little-endian CPU makes
/// the word `0x00BBGGRR`; format 1 stores B, G, R and is the identity; format 2
/// is a bitmask mode the compositor does not take over.
pub fn encode_pixel(format: u32, pixel: u32) -> u32 {
    match format {
        0 => {
            let red = (pixel >> 16) & 0xFF;
            let green = (pixel >> 8) & 0xFF;
            let blue = pixel & 0xFF;
            blue << 16 | green << 8 | red
        }
        _ => pixel,
    }
}

/// Self-test of the compositor core on a private 96x64 instance, so the live
/// frame is untouched. Returns (checks, failures).
///
/// This is the same code the host runs through `tests/gfx.rs`, which keeps the
/// in-kernel numbers honest: a check that cannot pass on the host cannot pass in
/// QEMU either.
pub fn self_test() -> (usize, usize) {
    let mut checks = 0usize;
    let mut failures = 0usize;
    {
        let mut check = |condition: bool| {
            checks += 1;
            if !condition {
                failures += 1;
            }
        };
        let Some(mut compositor) = Compositor::new(96, 64, BACKGROUND) else {
            return (1, 1);
        };
        let Some(panel) = compositor.add_surface(40, 24) else {
            return (1, 1);
        };
        if let Some(surface) = compositor.surface_mut(panel) {
            surface.x = 8;
            surface.y = 8;
            surface.z = 5;
            surface.fill_round_rect(Rect::new(0, 0, 40, 24), 6, PANEL_COLOR);
        }
        if compositor.add_cursor(20, 20).is_none() {
            return (1, 1);
        }
        check(compositor.compose() > 0);
        // Inside the rounded panel, away from the corners: half-transparent.
        let expected = blend(BACKGROUND, PANEL_COLOR);
        check(compositor.back_pixel(12, 12) == Some(expected));
        // Outside the panel the background survives.
        check(compositor.back_pixel(80, 60) == Some(BACKGROUND));
        // The rounded corner leaves the background visible at the panel corner.
        check(compositor.back_pixel(8, 8) == Some(BACKGROUND));
        // The cursor sits on top of the panel and is drawn opaque white.
        check(compositor.back_pixel(20, 20) == Some(0xFFFF_FFFF));
        // A cursor move damages a small rectangle, not the screen.
        check(compositor.move_cursor(2, 2));
        let damage = compositor.cursor_damage();
        check(!damage.is_empty());
        check(damage.area() < (compositor.width() * compositor.height()) as i64 / 20);
        check(compositor.compose() == damage.area());
    }
    (checks, failures)
}

/// Inverse of [`encode_pixel`], used by the `gfx pixel` readback.
pub fn decode_pixel(format: u32, raw: u32) -> u32 {
    match format {
        0 => {
            let blue = (raw >> 16) & 0xFF;
            let green = (raw >> 8) & 0xFF;
            let red = raw & 0xFF;
            red << 16 | green << 8 | blue
        }
        _ => raw,
    }
}

// ---------------------------------------------------------------------------
// Kernel integration
// ---------------------------------------------------------------------------

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod platform;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod shell;
