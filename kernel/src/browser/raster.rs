//! Filled shapes with exact 8-bit coverage: glyph outlines, SVG paths, round
//! boxes. Integer math only; coordinates are 1/256 pixel.

use alloc::vec;
use alloc::vec::Vec;

/// One pixel in path coordinates.
pub const ONE: i32 = 256;

/// Coverage of a shape. `left`/`top` place it relative to the path origin.
#[derive(Clone, Debug, Default)]
pub struct Mask {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub coverage: Vec<u8>,
}

/// Closed contours of straight lines; curves are flattened when added.
#[derive(Clone, Debug, Default)]
pub struct Path {
    points: Vec<(i32, i32)>,
    /// Index of the first point of each contour.
    starts: Vec<usize>,
}

impl Path {
    pub fn new() -> Self { Self::default() }
    pub fn is_empty(&self) -> bool { self.points.is_empty() }

    pub fn move_to(&mut self, x: i32, y: i32) {
        self.starts.push(self.points.len());
        self.points.push((x, y));
    }

    pub fn line_to(&mut self, x: i32, y: i32) {
        if self.points.is_empty() { self.move_to(x, y); } else { self.points.push((x, y)); }
    }

    pub fn last(&self) -> (i32, i32) { self.points.last().copied().unwrap_or((0, 0)) }

    pub fn quad_to(&mut self, cx: i32, cy: i32, x: i32, y: i32) {
        let (sx, sy) = self.last();
        let bend = (sx - 2 * cx + x).unsigned_abs().max((sy - 2 * cy + y).unsigned_abs());
        let steps = steps(bend / 4);
        for step in 1..=steps {
            let (t, u) = (step, steps - step);
            let mix = |a: i32, b: i32, c: i32| {
                ((a as i64 * (u * u) as i64 + 2 * b as i64 * (u * t) as i64 + c as i64 * (t * t) as i64) / (steps * steps) as i64) as i32
            };
            self.points.push((mix(sx, cx, x), mix(sy, cy, y)));
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cubic_to(&mut self, ax: i32, ay: i32, bx: i32, by: i32, x: i32, y: i32) {
        let (sx, sy) = self.last();
        let bend = (sx - 2 * ax + bx).unsigned_abs().max((sy - 2 * ay + by).unsigned_abs())
            .max((ax - 2 * bx + x).unsigned_abs()).max((ay - 2 * by + y).unsigned_abs());
        let steps = steps(bend);
        for step in 1..=steps {
            let (t, u) = (step as i64, (steps - step) as i64);
            let all = steps as i64 * steps as i64 * steps as i64;
            let mix = |a: i32, b: i32, c: i32, d: i32| {
                ((a as i64 * u * u * u + 3 * b as i64 * u * u * t + 3 * c as i64 * u * t * t + d as i64 * t * t * t) / all) as i32
            };
            self.points.push((mix(sx, ax, bx, x), mix(sy, ay, by, y)));
        }
    }

    /// Outline of a box with one radius per corner: top left, top right,
    /// bottom right, bottom left.
    pub fn round_rect(&mut self, x: i32, y: i32, width: i32, height: i32, radii: [i32; 4], reverse: bool) {
        // Distance of the control points of a quarter circle: 0.5523 * r.
        let k = |r: i32| r - (r as i64 * 141 / 255) as i32;
        let (right, bottom) = (x + width, y + height);
        let [tl, tr, br, bl] = radii;
        let mut other = Path::new();
        let path = if reverse { &mut other } else { &mut *self };
        path.move_to(x + tl, y);
        path.line_to(right - tr, y);
        if tr > 0 { path.cubic_to(right - k(tr), y, right, y + k(tr), right, y + tr); }
        path.line_to(right, bottom - br);
        if br > 0 { path.cubic_to(right, bottom - k(br), right - k(br), bottom, right - br, bottom); }
        path.line_to(x + bl, bottom);
        if bl > 0 { path.cubic_to(x + k(bl), bottom, x, bottom - k(bl), x, bottom - bl); }
        path.line_to(x, y + tl);
        if tl > 0 { path.cubic_to(x, y + k(tl), x + k(tl), y, x + tl, y); }
        if reverse {
            other.points.reverse();
            self.starts.push(self.points.len());
            self.points.extend(other.points);
        }
    }

    pub fn contours(&self) -> impl Iterator<Item = &[(i32, i32)]> + '_ {
        self.starts.iter().enumerate().map(|(index, start)| {
            &self.points[*start..self.starts.get(index + 1).copied().unwrap_or(self.points.len())]
        })
    }

    /// Rasterise. `limit` is the largest width and height of the result.
    pub fn fill(&self, even_odd: bool, limit: i32) -> Option<Mask> {
        let first = *self.points.first()?;
        let (mut x0, mut y0, mut x1, mut y1) = (first.0, first.1, first.0, first.1);
        for (x, y) in &self.points {
            x0 = x0.min(*x); x1 = x1.max(*x); y0 = y0.min(*y); y1 = y1.max(*y);
        }
        let (left, top) = (x0 >> 8, y0 >> 8);
        let width = (((x1 + 255) >> 8) - left).clamp(1, limit);
        let height = (((y1 + 255) >> 8) - top).clamp(1, limit);
        let mut cells = Cells::new(width, height)?;
        for contour in self.contours() {
            for (index, from) in contour.iter().enumerate() {
                let to = contour[(index + 1) % contour.len()];
                cells.line(from.0 - left * ONE, from.1 - top * ONE, to.0 - left * ONE, to.1 - top * ONE);
            }
        }
        Some(Mask { left, top, width, height, coverage: cells.finish(even_odd) })
    }
}

fn steps(bend: u32) -> i32 {
    // The error of a step falls with its square; 1/16 pixel is invisible.
    let mut steps = 1;
    while (steps * steps) as u32 * 16 < bend && steps < 32 { steps += 1; }
    steps
}

/// Signed area and height of every edge in every cell (the scan converter of
/// Raph Levien's font renderer and of FreeType, in one buffer).
struct Cells {
    width: i32,
    height: i32,
    /// `(height, area)` with one spare column for edges right of the shape.
    cells: Vec<(i32, i32)>,
}

impl Cells {
    fn new(width: i32, height: i32) -> Option<Self> {
        let count = (width as usize + 1).checked_mul(height as usize)?;
        let mut cells = Vec::new();
        cells.try_reserve_exact(count).ok()?;
        cells.resize(count, (0, 0));
        Some(Self { width, height, cells })
    }

    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        if y0 == y1 { return; }
        let (down, xa, ya, xb, yb) = if y0 < y1 { (1, x0, y0, x1, y1) } else { (-1, x1, y1, x0, y0) };
        let (dx, dy) = ((xb - xa) as i64, (yb - ya) as i64);
        let from = ya.max(0);
        let to = yb.min(self.height * ONE);
        let at = |y: i32| xa + (dx * (y - ya) as i64 / dy) as i32;
        let mut y = from;
        while y < to {
            let row = y >> 8;
            let end = ((row + 1) << 8).min(to);
            self.span(row, down, at(y), y & 255, at(end), end - (row << 8));
            y = end;
        }
    }

    /// Part of an edge inside one row; `ya < yb`, both 0..=256.
    fn span(&mut self, row: i32, down: i32, xa: i32, ya: i32, xb: i32, yb: i32) {
        let limit = self.width * ONE;
        let (xa, xb) = (xa.clamp(0, limit), xb.clamp(0, limit));
        let base = row as usize * (self.width as usize + 1);
        let mut put = |cell: i32, fx: i32, dy: i32| {
            let entry = &mut self.cells[base + cell as usize];
            entry.0 += down * dy;
            entry.1 += down * dy * fx;
        };
        if xa >> 8 == xb >> 8 {
            let cell = xa >> 8;
            put(cell, (xa & 255) + (xb & 255), yb - ya);
            return;
        }
        let (step, total) = (if xb > xa { 1 } else { -1 }, (xb - xa).abs());
        let height = yb - ya;
        let mut x = xa;
        let mut done = 0;
        loop {
            let cell = if step > 0 { x >> 8 } else { (x - 1) >> 8 };
            let edge = if step > 0 { (cell + 1) << 8 } else { cell << 8 };
            let next = if step > 0 { edge.min(xb) } else { edge.max(xb) };
            let reached = if next == xb { height } else { height * (next - xa).abs() / total };
            put(cell, (x - (cell << 8)) + (next - (cell << 8)), reached - done);
            done = reached;
            x = next;
            if x == xb { break; }
        }
    }

    fn finish(self, even_odd: bool) -> Vec<u8> {
        let mut out = vec![0u8; self.width as usize * self.height as usize];
        for (cells, row) in self.cells.chunks_exact(self.width as usize + 1).zip(out.chunks_exact_mut(self.width as usize)) {
            let mut cover = 0;
            for (cell, pixel) in cells.iter().zip(row) {
                cover += cell.0;
                // Full cell: 256 * 512 = 1 << 17.
                let mut value = (cover * 512 - cell.1).abs();
                if even_odd {
                    value &= (1 << 18) - 1;
                    if value > 1 << 17 { value = (1 << 18) - value; }
                }
                *pixel = ((value.min(1 << 17) * 255 + (1 << 16)) >> 17) as u8;
            }
        }
        out
    }
}
