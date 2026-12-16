use super::{MAX_DAMAGE, OPAQUE};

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

    pub fn expand(&self, radius: i32) -> Rect {
        Rect::new(
            self.x.saturating_sub(radius),
            self.y.saturating_sub(radius),
            self.width.saturating_add(radius.saturating_mul(2)),
            self.height.saturating_add(radius.saturating_mul(2)),
        )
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
/// surface keeps its own transparency: painting a translucent colour onto an
/// empty surface leaves its alpha intact. The frame path never needs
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

