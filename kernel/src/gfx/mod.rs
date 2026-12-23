//! ANGEL GFX — a compositor with framebuffer scanout.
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
//!     path, and an opaque pixel is copied instead of blended,
//!   * a surface may ask for a backdrop blur; the compositor box-blurs the
//!     rectangle behind it before the surface is blended on top, and reports
//!     what that cost.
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
pub const MAX_SURFACES: usize = 48;

/// Largest back buffer the compositor will allocate (4096x2304 at 32 bpp).
pub const MAX_PIXELS: i64 = 4096 * 2304;

/// Alpha value of a fully opaque pixel.
pub const OPAQUE: u8 = 255;

/// Largest backdrop blur radius the compositor runs, in pixels. A surface that
/// asks for more is clamped: past this the cost climbs and the picture barely
/// changes.
pub const MAX_BLUR_RADIUS: i32 = 24;

/// Corner selectors for [`Surface::fill_round_rect_corners`].
pub const CORNER_TOP_LEFT: u8 = 0b0001;
pub const CORNER_TOP_RIGHT: u8 = 0b0010;
pub const CORNER_BOTTOM_RIGHT: u8 = 0b0100;
pub const CORNER_BOTTOM_LEFT: u8 = 0b1000;
/// Every corner, which is what [`Surface::fill_round_rect`] uses.
pub const CORNER_ALL: u8 = 0b1111;

/// Desktop background colour behind every surface.
pub mod tokens;
pub const BACKGROUND: u32 = tokens::WALLPAPER;

/// Colour of the test panel.
pub const PANEL_COLOR: u32 = tokens::GLASS_TINT;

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

mod geometry;
mod scanout;
mod scene;
pub use scene::GpuScene;
use scene::RenderScene;
use scanout::{CursorPlane, ScanoutFlush};
pub use scanout::OpaqueRegion;
pub use geometry::*;
pub mod font;
pub mod icons;
pub mod widgets;
pub mod output;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod bochs;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod virtio_gpu;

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
    /// Backdrop blur radius in pixels, zero for a sharp backdrop.
    pub blur_radius: i32,
    pub shadow: bool,
    /// Rectangle used by the last composed frame, in screen space.
    last_rect: Rect,
    /// Rectangle changed since the last frame, in surface space.
    pending: Rect,
    texture_revision: u64,
    texture_damage: Rect,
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
            blur_radius: 0,
            shadow: false,
            last_rect: Rect::EMPTY,
            pending: Rect::EMPTY,
            texture_revision: 0,
            texture_damage: Rect::EMPTY,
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

    pub fn clear_rect(&mut self, rect: Rect) {
        let target = Rect::new(0, 0, self.width, self.height).intersect(&rect);
        for y in target.y..target.bottom() {
            let row = y as usize * self.width as usize;
            self.pixels[row + target.x as usize..row + target.right() as usize].fill(0);
        }
        self.invalidate(target);
    }

    /// Ask for a blurred backdrop under this surface, in pixels; zero turns it
    /// off. The compositor blurs the rectangle behind the surface before it
    /// blends the surface on top, so the window reads as frosted glass.
    ///
    /// The blur never allocates on the frame path: the compositor keeps one
    /// scratch row and grows it once. When that buffer cannot be had, the blur
    /// is skipped and the surface draws sharp, which is the fallback.
    pub fn set_blur_radius(&mut self, radius: i32) {
        let radius = radius.clamp(0, MAX_BLUR_RADIUS);
        if self.blur_radius == radius {
            return;
        }
        self.blur_radius = radius;
        self.invalidate_all();
    }

    pub fn set_glass_material(&mut self) {
        self.set_blur_radius(tokens::BLUR_RADIUS);
        self.shadow = true;
        self.invalidate_all();
    }

    /// Fill a rectangle with all four corners rounded.
    ///
    /// Pixels outside the rounded shape are untouched, so the corners show what
    /// is below the surface. Edge pixels are anti-aliased with 16 samples, and
    /// the colour is blended into the surface, so a half-transparent panel comes
    /// out half-transparent at the edges as well.
    ///
    /// `radius` is clamped to half the shorter side. The returned rectangle is
    /// the changed area in surface space.
    pub fn fill_round_rect(&mut self, rect: Rect, radius: i32, color: u32) -> Rect {
        self.fill_round_rect_corners(rect, radius, CORNER_ALL, color)
    }

    /// Fill a rectangle with only the corners in `corners` rounded.
    ///
    /// A corner whose bit is clear is square, so a title bar can round its top
    /// two corners and stay flush with the body along the bottom. The rest is
    /// exactly [`Surface::fill_round_rect`].
    pub fn fill_round_rect_corners(
        &mut self,
        rect: Rect,
        radius: i32,
        corners: u8,
        color: u32,
    ) -> Rect {
        let target = Rect::new(0, 0, self.width, self.height).intersect(&rect);
        if target.is_empty() {
            return Rect::EMPTY;
        }
        let radius = radius
            .max(0)
            .min(target.width / 2)
            .min(target.height / 2);
        if radius == 0 || corners & CORNER_ALL == 0 {
            return self.fill_rect(target, color);
        }
        let left = target.x;
        let top = target.y;
        let right = target.right();
        let bottom = target.bottom();
        for y in top..bottom {
            let row = y as usize * self.width as usize;
            for x in left..right {
                let coverage = round_rect_coverage(x, y, left, top, right, bottom, radius, corners);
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
/// `corners` decides which of those squares is an arc and which stays square.
pub fn round_rect_coverage(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
    radius: i32,
    corners: u8,
) -> u32 {
    if x < left || x >= right || y < top || y >= bottom {
        return 0;
    }
    if radius <= 0 { return 255; }
    let inner_left = left + radius;
    let inner_right = right - radius;
    let inner_top = top + radius;
    let inner_bottom = bottom - radius;
    if (x >= inner_left && x < inner_right) || (y >= inner_top && y < inner_bottom) {
        return 255;
    }
    // Corner square. A corner that is not rounded is part of the straight edge.
    let left_side = x < inner_left;
    let top_side = y < inner_top;
    let corner = match (top_side, left_side) {
        (true, true) => CORNER_TOP_LEFT,
        (true, false) => CORNER_TOP_RIGHT,
        (false, true) => CORNER_BOTTOM_LEFT,
        (false, false) => CORNER_BOTTOM_RIGHT,
    };
    if corners & corner == 0 {
        return 255;
    }
    // Sample the corner circle.
    let centre_x = if left_side { inner_left } else { inner_right };
    let centre_y = if top_side { inner_top } else { inner_bottom };
    let radius_squared = (radius * radius) as i64 * 64;
    let feather = radius as i64 * 64;
    let mut coverage = 0u32;
    for sample_y in 0..4 {
        for sample_x in 0..4 {
            // Sample positions relative to the corner centre, scaled by 8 so a
            // quarter-pixel grid stays integer.
            let dx = (x * 8 + sample_x * 2 + 1) - centre_x * 8;
            let dy = (y * 8 + sample_y * 2 + 1) - centre_y * 8;
            let inside = radius_squared - (dx * dx + dy * dy) as i64;
            coverage += if radius < 4 {
                if inside >= 0 { 255 } else { 0 }
            } else { ((inside + feather) * 255 / (feather * 2)).clamp(0, 255) as u32 };
        }
    }
    coverage / 16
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
    /// Time the backdrop blur took in the last composed frame.
    pub blur_us_last: u64,
    pub blur_us_total: u64,
    /// Pixels the backdrop blur has processed since boot.
    pub blur_pixels: u64,
}

/// The compositor: back buffer, surfaces, damage and frame budget.
/// The finished picture behind one glass surface: everything below it, already
/// blurred. While nothing below changes, a new frame of the surface starts from
/// here and neither the blur nor the lower surfaces run again.
struct Backdrop {
    surface: u32,
    rect: Rect,
    /// Every pixel of `rect` was written since the cache was made.
    complete: bool,
    /// Something below changed in this frame. The damage covers every pixel
    /// that differs, so the cache is good again once the frame is done.
    stale: bool,
    /// The top byte says whether the pixel is blurred (0xFF) or sharp (0), as
    /// it is outside the rounded corners of the surface.
    pixels: Vec<u32>,
}

pub struct Compositor {
    width: i32,
    height: i32,
    stride: i32,
    background: u32,
    back: Vec<u32>,
    work: Vec<u32>,
    blur_base: Vec<u32>,
    repaint: Vec<Rect>,
    /// One row/column buffer for the backdrop blur, grown once and reused. It is
    /// not allocated in `new` so a machine with a tight heap still gets a
    /// compositor: a blur that cannot allocate is skipped, not fatal.
    blur_scratch: Vec<u32>,
    backdrops: Vec<Backdrop>,
    /// What changed since the last frame, with the surface it came from. The id
    /// 0 stands for changes that belong to no surface.
    sources: Vec<(u32, Rect)>,
    surfaces: Vec<Surface>,
    damage: Damage,
    /// Area left behind by removed surfaces since the last frame. It lives
    /// outside `damage` because `compose` clears that list before collecting;
    /// without this a closed window would leave its pixels on the display.
    removed_damage: Rect,
    cursor_surface: Option<u32>,
    cursor_damage: Rect,
    cursor_x: i32,
    cursor_y: i32,
    next_id: u32,
    force_full: bool,
    outputs: Vec<Scanout>,
    scanout_flush: Option<ScanoutFlush>,
    cursor_plane: Option<CursorPlane>,
    cursor_on_plane: bool,
    opaque_backdrop: Option<(u32, u64)>,
    render_scene: Option<RenderScene>,
    gpu_frame: bool,
    stats: FrameStats,
}

/// The presented surface: address, row stride and GOP pixel format.
#[derive(Clone, Copy)]
pub struct Framebuffer {
    pub base: u64,
    pub stride: i32,
    pub format: u32,
    /// GOP PixelBitMask channels, in red, green, blue order.
    pub mask: [u32; 3],
}

/// One independent scanout inside the compositor's virtual canvas.
///
/// `rect` is the part of the composed canvas this output shows; the target is
/// its own framebuffer, with its own stride, format and masks. Presenting
/// clips every damaged rectangle to each output, so two outputs never write
/// into each other's memory.
#[derive(Clone, Copy)]
pub struct Scanout {
    pub rect: Rect,
    pub target: Framebuffer,
}

/// Reject masks that overlap, are fragmented, or leave no colour channel.
/// A GOP mode with an invalid mask must not become the display owner.
pub fn valid_pixel_mask(mask: [u32; 3]) -> bool {
    let mut used = 0u32;
    for channel in mask {
        if channel == 0 || channel & used != 0 { return false; }
        let shifted = channel >> channel.trailing_zeros();
        if shifted & shifted.wrapping_add(1) != 0 { return false; }
        used |= channel;
    }
    true
}

fn mask_channel(value: u32, mask: u32) -> u32 {
    let shift = mask.trailing_zeros();
    let maximum = (mask >> shift) as u64;
    (((value as u64 * maximum + 127) / 255) as u32) << shift
}

fn unmask_channel(raw: u32, mask: u32) -> u32 {
    let shift = mask.trailing_zeros();
    let maximum = (mask >> shift) as u64;
    ((((raw & mask) >> shift) as u64 * 255 + maximum / 2) / maximum) as u32
}

/// Encode a compositor pixel for the selected GOP scanout backend.
pub fn encode_scanout(target: Framebuffer, pixel: u32) -> u32 {
    if target.format != 2 { return encode_pixel(target.format, pixel); }
    let red = (pixel >> 16) & 255;
    let green = (pixel >> 8) & 255;
    let blue = pixel & 255;
    mask_channel(red, target.mask[0])
        | mask_channel(green, target.mask[1])
        | mask_channel(blue, target.mask[2])
}

/// Decode a GOP pixel for diagnostics and readback.
pub fn decode_scanout(target: Framebuffer, raw: u32) -> u32 {
    if target.format != 2 { return decode_pixel(target.format, raw); }
    unmask_channel(raw, target.mask[0]) << 16
        | unmask_channel(raw, target.mask[1]) << 8
        | unmask_channel(raw, target.mask[2])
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
        back.resize(pixels as usize, 0);
        let mut work = Vec::new();
        if work.try_reserve_exact(pixels as usize).is_err() {
            return None;
        }
        work.resize(pixels as usize, background);
        let mut blur_base = Vec::new();
        if blur_base.try_reserve_exact(pixels as usize).is_err() {
            return None;
        }
        blur_base.resize(pixels as usize, background);
        Some(Compositor {
            width,
            height,
            stride: width,
            background,
            back,
            work,
            blur_base,
            repaint: Vec::new(),
            blur_scratch: Vec::new(),
            backdrops: Vec::new(),
            sources: Vec::new(),
            surfaces: Vec::new(),
            damage: Damage::new(),
            removed_damage: Rect::EMPTY,
            cursor_surface: None,
            cursor_damage: Rect::EMPTY,
            cursor_x: 0,
            cursor_y: 0,
            next_id: 1,
            force_full: true,
            outputs: Vec::new(),
            scanout_flush: None,
            cursor_plane: None,
            cursor_on_plane: false,
            opaque_backdrop: None,
            render_scene: None,
            gpu_frame: false,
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
        self.outputs.clear();
        self.outputs.push(Scanout { rect: self.bounds(), target });
        self.force_full = true;
    }

    /// Primary scanout target, kept for callers that only read one pixel or
    /// check that a framebuffer is attached.
    pub fn target(&self) -> Option<Framebuffer> {
        self.outputs.first().map(|output| output.target)
    }

    pub fn outputs(&self) -> &[Scanout] {
        &self.outputs
    }

    /// Resize the virtual canvas that holds every output. Existing surface
    /// pixels stay; the caller repaints what it owns. Fails cleanly when the
    /// new buffers cannot be allocated or exceed the pixel cap.
    pub fn set_canvas(&mut self, width: i32, height: i32) -> bool {
        if width <= 0 || height <= 0 {
            return false;
        }
        let pixels = match (width as i64).checked_mul(height as i64) {
            Some(pixels) if pixels > 0 && pixels <= MAX_PIXELS => pixels,
            _ => return false,
        };
        let mut back = Vec::new();
        if back.try_reserve_exact(pixels as usize).is_err() {
            return false;
        }
        back.resize(pixels as usize, 0);
        let mut work = Vec::new();
        if work.try_reserve_exact(pixels as usize).is_err() {
            return false;
        }
        work.resize(pixels as usize, self.background);
        let mut blur_base = Vec::new();
        if blur_base.try_reserve_exact(pixels as usize).is_err() {
            return false;
        }
        blur_base.resize(pixels as usize, self.background);
        self.width = width;
        self.height = height;
        self.stride = width;
        self.back = back;
        self.work = work;
        self.blur_base = blur_base;
        self.repaint.clear();
        self.removed_damage = Rect::EMPTY;
        self.force_full = true;
        true
    }

    /// Install the complete set of independent outputs. The canvas grows to
    /// the bounding rectangle of all outputs; when it changes, the new buffers
    /// are allocated before anything is committed.
    pub fn configure_outputs(&mut self, outputs: &[Scanout]) -> bool {
        if outputs.is_empty() || outputs.len() > output::MAX_OUTPUTS {
            return false;
        }
        let mut canvas = Rect::EMPTY;
        for output in outputs {
            if output.rect.is_empty() || output.target.stride < output.rect.width {
                return false;
            }
            canvas = if canvas.is_empty() {
                output.rect
            } else {
                canvas.union(&output.rect)
            };
        }
        if canvas.x != 0 || canvas.y != 0 {
            return false;
        }
        if self.width != canvas.width || self.height != canvas.height {
            if !self.set_canvas(canvas.width, canvas.height) {
                return false;
            }
        }
        self.outputs.clear();
        self.outputs.extend_from_slice(outputs);
        self.force_full = true;
        true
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
            self.removed_damage = self.removed_damage.union(&removed.last_rect);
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

    /// Resize one app surface while keeping the pixels that still fit.
    pub fn resize_surface(&mut self, id: u32, width: i32, height: i32) -> bool {
        let Some(surface) = self.surface_mut(id) else { return false; };
        if width <= 0 || height <= 0 || width as i64 * height as i64 > MAX_PIXELS {
            return false;
        }
        if surface.width == width && surface.height == height { return true; }
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(width as usize * height as usize).is_err() { return false; }
        pixels.resize(width as usize * height as usize, 0);
        let copy_width = width.min(surface.width) as usize;
        for y in 0..height.min(surface.height) as usize {
            pixels[y * width as usize..y * width as usize + copy_width]
                .copy_from_slice(&surface.pixels[y * surface.width as usize
                    ..y * surface.width as usize + copy_width]);
        }
        let old = surface.last_rect;
        surface.pixels = pixels;
        surface.width = width;
        surface.height = height;
        surface.invalidate_all();
        self.removed_damage = self.removed_damage.union(&old);
        true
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
    pub fn has_output(&self, rect: Rect) -> bool {
        self.outputs.iter().any(|output| output.rect == rect)
    }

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
            self.sources.push((0, self.bounds()));
            self.force_full = false;
        }
        let bounds = self.bounds();
        if !self.removed_damage.is_empty() {
            let area = self.removed_damage.expand(tokens::SHADOW_RADIUS + tokens::SHADOW_OFFSET_Y).intersect(&bounds);
            self.damage.add(area);
            self.sources.push((0, area));
            self.removed_damage = Rect::EMPTY;
        }
        for index in 0..self.surfaces.len() {
            let surface = &mut self.surfaces[index];
            let current = surface.visible_rect();
            if !surface.pending.is_empty() {
                surface.texture_revision = surface.texture_revision.wrapping_add(1);
                surface.texture_damage = surface.pending;
            }
            if self.opaque_backdrop.is_some_and(|(id, _)| id == surface.id)
                && (!surface.pending.is_empty() || current != surface.last_rect)
            {
                if let Some((_, revision)) = &mut self.opaque_backdrop {
                    *revision = revision.wrapping_add(1);
                }
            }
            if !surface.visible || (self.cursor_on_plane && self.cursor_surface == Some(surface.id)) {
                if !surface.last_rect.is_empty() {
                    let area = surface.last_rect.expand(tokens::SHADOW_RADIUS + tokens::SHADOW_OFFSET_Y).intersect(&bounds);
                    self.damage.add(area);
                    self.sources.push((surface.id, area));
                    surface.last_rect = Rect::EMPTY;
                }
                surface.pending = Rect::EMPTY;
                continue;
            }
            if current != surface.last_rect {
                let reach = if surface.shadow {
                    tokens::SHADOW_RADIUS + tokens::SHADOW_OFFSET_Y
                } else { 0 };
                let area = current.union(&surface.last_rect).expand(reach).intersect(&bounds);
                self.damage.add(area);
                self.sources.push((surface.id, area));
                surface.last_rect = current;
            }
            let pending = surface.pending_rect();
            if !pending.is_empty() {
                self.damage.add(pending.intersect(&bounds));
                self.sources.push((surface.id, pending));
                surface.pending = Rect::EMPTY;
            }
        }
    }

    /// Compose one frame into the back buffer.
    ///
    /// Returns the number of pixels composed, zero when nothing changed. The
    /// damage list is left in place for [`Compositor::present`].
    pub fn compose(&mut self) -> i64 {
        let returning_from_gpu = core::mem::take(&mut self.gpu_frame);
        if returning_from_gpu {
            self.invalidate_all();
        }
        if !self.prepare_frame() {
            return 0;
        }
        let composed = self.render_cpu();
        if returning_from_gpu {
            self.repaint.clear();
            self.repaint.push(self.bounds());
            return self.bounds().area();
        }
        composed
    }

    fn prepare_frame(&mut self) -> bool {
        self.damage.clear();
        self.sources.clear();
        self.repaint.clear();
        self.sync_cursor_plane();
        self.collect_damage();
        if self.damage.is_empty() {
            self.stats.idle_frames += 1;
            self.stats.compose_us_last = 0;
            self.stats.blur_us_last = 0;
            return false;
        }
        self.sort_surfaces();

        let bounds = self.bounds();
        // A change spreads into the glass above it, and from there further up,
        // but never into a surface below. Changes of no surface count as lowest.
        let mut spread: Vec<(usize, Rect)> = self.sources.iter().map(|(id, rect)| {
            (self.surfaces.iter().position(|surface| surface.id == *id && surface.visible).map_or(0, |index| index + 1), *rect)
        }).collect();
        for (index, surface) in self.surfaces.iter().enumerate() {
            if !surface.visible || surface.blur_radius == 0 {
                continue;
            }
            for at in 0..spread.len() {
                let (level, rect) = spread[at];
                if level > index { continue; }
                let affected = rect.expand(surface.blur_radius).intersect(&surface.visible_rect()).intersect(&bounds);
                if !affected.is_empty() {
                    self.damage.add(affected);
                    spread.push((index + 1, affected));
                }
            }
        }

        true
    }

    /// Drop the backdrops that no longer match their surface or what is below.
    fn check_backdrops(&mut self) {
        let halo = self.damage_halo();
        let bounds = self.bounds();
        let (surfaces, sources) = (&self.surfaces, &self.sources);
        self.backdrops.retain(|cache| {
            let Some(index) = surfaces.iter().position(|surface| surface.id == cache.surface) else { return false; };
            let surface = &surfaces[index];
            surface.visible && surface.blur_radius > 0 && surface.visible_rect().intersect(&bounds) == cache.rect
        });
        for cache in &mut self.backdrops {
            let index = surfaces.iter().position(|surface| surface.id == cache.surface).unwrap_or(0);
            let reach = cache.rect.expand(halo + surfaces[index].blur_radius);
            // A hidden surface left its place in the list, so its id counts as below.
            let below = |id: u32| id == 0 || surfaces.iter().position(|surface| surface.id == id)
                .is_none_or(|other| other < index || !surfaces[other].visible);
            if sources.iter().any(|(id, rect)| below(*id) && !rect.intersect(&reach).is_empty()) { cache.stale = true; }
        }
    }

    /// Paint one damaged rectangle from the backdrop cache. False when the
    /// cache does not cover it; nothing on the display changed then.
    fn render_cached(&mut self, rect: Rect) -> bool {
        let hidden = |surface: &Surface| !surface.visible || (self.cursor_on_plane && self.cursor_surface == Some(surface.id));
        let cached = |surface: &Surface| self.backdrops.iter().find(|cache| cache.surface == surface.id && cache.complete && !cache.stale);
        let mut from = None;
        for (index, surface) in self.surfaces.iter().enumerate().rev() {
            if hidden(surface) || surface.blur_radius == 0 || surface.visible_rect().intersect(&rect).is_empty() { continue; }
            let Some(cache) = cached(surface) else { return false; };
            if cache.rect.intersect(&rect) == rect { from = Some(index); break; }
        }
        let Some(from) = from else { return false; };
        let stride = self.stride;
        for index in from..self.surfaces.len() {
            let surface = &self.surfaces[index];
            if hidden(surface) { continue; }
            if surface.shadow && index > from { draw_shadow(&mut self.work, stride, rect, surface.visible_rect()); }
            if surface.blur_radius > 0 {
                if let Some(cache) = self.backdrops.iter().find(|cache| cache.surface == surface.id) {
                    let area = cache.rect.intersect(&rect);
                    for y in area.y..area.bottom() {
                        let to = (y * stride + area.x) as usize;
                        let source = ((y - cache.rect.y) * cache.rect.width + area.x - cache.rect.x) as usize;
                        let top = if surface.shadow { ((y - surface.y) * surface.width + area.x - surface.x) as usize } else { 0 };
                        for x in 0..area.width as usize {
                            let pixel = cache.pixels[source + x];
                            // A corner that opened or closed needs the slow way.
                            if surface.shadow && (surface.pixels[top + x] >> 24 == 0) != (pixel >> 24 == 0) { return false; }
                            self.work[to + x] = pixel | 0xFF00_0000;
                        }
                    }
                }
            }
            compose_surface(&mut self.work, stride, rect, surface);
        }
        true
    }

    /// Keep what is behind a surface, right before the surface goes on top.
    fn keep_backdrop(&mut self, index: usize, tile: Rect, damaged: Rect) {
        let surface = &self.surfaces[index];
        let behind = surface.visible_rect().intersect(&self.bounds());
        if behind.is_empty() { return; }
        let position = match self.backdrops.iter().position(|cache| cache.surface == surface.id && cache.rect == behind) {
            Some(position) => position,
            None => {
                // A first frame that shows only a part is not worth keeping.
                if damaged.intersect(&behind) != behind { return; }
                let mut pixels = Vec::new();
                let count = behind.area() as usize;
                if pixels.try_reserve_exact(count).is_err() { return; }
                pixels.resize(count, 0);
                self.backdrops.push(Backdrop { surface: surface.id, rect: behind, complete: false, stale: false, pixels });
                self.backdrops.len() - 1
            }
        };
        let cache = &mut self.backdrops[position];
        let area = behind.intersect(&damaged).intersect(&tile);
        if area == behind { cache.complete = true; }
        for y in area.y..area.bottom() {
            let from = (y * self.stride + area.x) as usize;
            let to = ((y - behind.y) * behind.width + area.x - behind.x) as usize;
            let top = ((y - surface.y) * surface.width + area.x - surface.x) as usize;
            for x in 0..area.width as usize {
                let sharp = surface.shadow && surface.pixels[top + x] >> 24 == 0;
                cache.pixels[to + x] = (self.work[from + x] & 0xFF_FFFF) | if sharp { 0 } else { 0xFF00_0000 };
            }
        }
    }

    fn render_cpu(&mut self) -> i64 {
        let start = now_cycles();
        self.check_backdrops();
        let mut rects = [Rect::EMPTY; MAX_DAMAGE];
        let count = self.damage.len();
        for index in 0..count {
            rects[index] = self.damage.rects()[index].intersect(&self.bounds());
        }

        let mut composed = 0i64;
        let mut blur_cycles = 0u64;
        let mut blur_pixels = 0i64;
        let stride = self.stride;
        let halo = self.damage_halo();
        let bounds = self.bounds();
        for rect in rects.iter().take(count) {
            if rect.is_empty() {
                continue;
            }
            let cached = self.render_cached(*rect);
            let tile = if cached { Rect::EMPTY } else { rect.expand(halo).intersect(&bounds) };
            for y in tile.y..tile.bottom() {
                let row = y as usize * stride as usize;
                for pixel in &mut self.work[row + tile.x as usize..row + tile.right() as usize] {
                    *pixel = self.background;
                }
            }
            for index in 0..if cached { 0 } else { self.surfaces.len() } {
                let surface = &self.surfaces[index];
                if !surface.visible || (self.cursor_on_plane && self.cursor_surface == Some(surface.id)) {
                    continue;
                }
                if surface.shadow {
                    draw_shadow(&mut self.work, stride, tile, surface.visible_rect());
                }
                // The blur runs over the rectangle behind this surface, which
                // was just repainted with the background and every surface
                // below it, and before the surface itself is blended on top.
                if surface.blur_radius > 0 {
                    let behind = surface.visible_rect().intersect(&self.bounds());
                    let region = behind.expand(surface.blur_radius).intersect(&tile);
                    if !region.is_empty() {
                        for y in region.y..region.bottom() {
                            let row = y as usize * stride as usize;
                            let range = row + region.x as usize..row + region.right() as usize;
                            self.blur_base[range.clone()].copy_from_slice(&self.work[range]);
                        }
                        let start = now_cycles();
                        let pixels = blur_region(
                            &mut self.work,
                            stride,
                            region,
                            surface.blur_radius,
                            &mut self.blur_scratch,
                        );
                        blur_cycles += now_cycles().saturating_sub(start);
                        blur_pixels += pixels;
                        for y in region.y..region.bottom() {
                            let row = y as usize * stride as usize;
                            for x in region.x..region.right() {
                                if !behind.contains(x, y)
                                    || (surface.shadow
                                        && surface.pixel(x - surface.x, y - surface.y) >> 24 == 0) {
                                    let index = row + x as usize;
                                    self.work[index] = self.blur_base[index];
                                }
                            }
                        }
                    }
                }
                if surface.blur_radius > 0 { self.keep_backdrop(index, tile, *rect); }
                compose_surface(&mut self.work, stride, tile, &self.surfaces[index]);
            }
            for y in rect.y..rect.bottom() {
                let row = y as usize * stride as usize;
                let mut x = rect.x;
                while x < rect.right() {
                    let index = row + x as usize;
                    if self.back[index] == self.work[index] {
                        x += 1;
                        continue;
                    }
                    let start_x = x;
                    while x < rect.right() {
                        let index = row + x as usize;
                        if self.back[index] == self.work[index] {
                            break;
                        }
                        self.back[index] = self.work[index];
                        x += 1;
                    }
                    self.repaint.push(Rect::new(start_x, y, x - start_x, 1));
                    composed += (x - start_x) as i64;
                }
            }
        }

        for cache in &mut self.backdrops { cache.stale = false; }
        self.stats.frames += 1;
        self.stats.composed_pixels += composed as u64;
        self.stats.damage_merges = self.damage.merges();
        self.stats.blur_us_last = cycles_to_us(blur_cycles);
        self.stats.blur_us_total += self.stats.blur_us_last;
        self.stats.blur_pixels += blur_pixels.max(0) as u64;
        let elapsed = now_cycles().saturating_sub(start);
        self.stats.compose_us_last = cycles_to_us(elapsed);
        self.stats.compose_us_total += self.stats.compose_us_last;
        composed
    }

    pub fn repaint_rects(&self) -> &[Rect] {
        &self.repaint
    }

    /// Compose and present one frame. This is the only path to the display.
    pub fn frame(&mut self) -> i64 {
        if let Some(pixels) = self.frame_on_gpu() {
            return pixels;
        }
        let composed = self.compose();
        if composed == 0 {
            return 0;
        }
        self.present()
    }

    /// Reacquire scanout from a direct writer. Even unchanged pixels need
    /// copying because the previous owner could have overwritten any of them.
    pub fn reclaim_display(&mut self) {
        self.invalidate_all();
        self.compose();
        self.repaint.clear();
        self.repaint.push(self.bounds());
        self.present();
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

mod blur;
pub(crate) use blur::blur_region;

fn draw_shadow(back: &mut [u32], stride: i32, tile: Rect, window: Rect) {
    let shifted = window.translate(0, tokens::SHADOW_OFFSET_Y);
    let region = shifted.expand(tokens::SHADOW_RADIUS).intersect(&tile);
    for y in region.y..region.bottom() {
        for x in region.x..region.right() {
            if window.contains(x, y) {
                continue;
            }
            let dx = (shifted.x - x).max(0).max(x - shifted.right() + 1);
            let dy = (shifted.y - y).max(0).max(y - shifted.bottom() + 1);
            let distance = dx.max(dy);
            if distance >= tokens::SHADOW_RADIUS {
                continue;
            }
            let alpha = (tokens::SHADOW_ALPHA as i32
                * (tokens::SHADOW_RADIUS - distance) / tokens::SHADOW_RADIUS) as u32;
            let index = y as usize * stride as usize + x as usize;
            back[index] = blend(back[index], alpha << 24);
        }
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
        let repainted = compositor.compose();
        check(repainted > 0 && repainted <= damage.area());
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
// Window layer and kernel integration
// ---------------------------------------------------------------------------

pub mod wm;
pub mod windows;

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod desktop;

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod platform;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod shell;

#[cfg(feature = "desktop-pet")]
pub mod desktop_pet;
#[cfg(feature = "desktop-pet")]
mod pet_model;
