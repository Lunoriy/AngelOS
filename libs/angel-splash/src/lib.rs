//! ANGEL SPLASH — the first screen that belongs to AngelOS!.
//!
//! The loader paints the first frame and every later boot milestone repaints
//! one step of the progress line. The mark is drawn from filled shapes in code
//! and the text uses the shipped 13x15 font. There is no image decoder here,
//! no allocation, no polling, no timer and no animation loop.
//!
//! Every entry point is best effort: an absent or unexpected framebuffer makes
//! the call return `false` without touching memory, so the boot continues as it
//! did before. Set [`ENABLED`] to `false` in this one line to switch the whole
//! splash off in both the loader and the kernel.

#![no_std]

use angel_bootinfo::Screen;

/// One-line switch for the boot splash in the loader and the kernel.
pub const ENABLED: bool = true;

/// The accent colour shared with the login screen and the terminal.
pub const ACCENT: u32 = 0x00F2_F2F2;

/// Dark background the splash paints over firmware output.
pub const BACKGROUND: u32 = 0x0008_0808;

const TITLE_COLOR: u32 = 0x00F2_F2F2;
const START_TEXT: u32 = 0x00B0_B0B0;
const TRACK_COLOR: u32 = 0x0030_3030;

const TITLE: &[u8] = b"AngelOS!";
const STATUS: &[u8] = b"Starting ...";

static FONT: &[u8] = include_bytes!("../../../assets/font/angel-13x15.fnt");
const FONT_MAGIC: &[u8; 8] = b"ANGLFONT";
const FONT_HEADER: usize = 12;

const MIN_WIDTH: u32 = 320;
const MIN_HEIGHT: u32 = 200;

/// The four boot milestones, in order. `None` is the first frame before the
/// loader has finished.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SplashStep {
    None = 0,
    LoaderDone = 1,
    MemoryMap = 2,
    Framebuffer = 3,
    StartingShell = 4,
}

impl SplashStep {
    pub const COUNT: usize = 4;

    fn reached(self) -> usize {
        (self as usize).min(Self::COUNT)
    }
}

/// True when the splash is allowed to paint at all.
pub const fn enabled() -> bool {
    ENABLED
}

/// True when the surface is a plain 32-bit direct framebuffer that fits the
/// complete stride. Anything unexpected disables the splash for this boot.
pub fn available(screen: &Screen) -> bool {
    if !screen.valid
        || screen.base == 0
        || screen.width < MIN_WIDTH
        || screen.height < MIN_HEIGHT
        || screen.stride < screen.width
        || screen.bytes == 0
    {
        return false;
    }
    if screen.format > 2 {
        return false;
    }
    if screen.format == 2 {
        let [red, green, blue] = screen.mask;
        if red == 0
            || green == 0
            || blue == 0
            || red & green != 0
            || red & blue != 0
            || green & blue != 0
        {
            return false;
        }
    }
    let Some(pixels) = (screen.stride as u64).checked_mul(screen.height as u64) else {
        return false;
    };
    let Some(bytes) = pixels.checked_mul(4) else {
        return false;
    };
    bytes <= screen.bytes && screen.base.checked_add(bytes).is_some()
}

/// Paint the complete first frame with `step` milestones lit. This clears the
/// firmware text and is the only full paint before the final clear.
pub fn paint(screen: &Screen, step: SplashStep) -> bool {
    if !ENABLED || !available(screen) {
        return false;
    }
    let Some(font) = load_font() else {
        return false;
    };
    fill_screen(screen, BACKGROUND);
    let layout = layout(screen, font);
    draw_mark(screen, &layout);
    draw_text(
        screen,
        font,
        TITLE,
        layout.title_top,
        layout.title_scale,
        TITLE_COLOR,
        layout.title_left,
    );
    draw_progress(screen, &layout, step);
    draw_text(
        screen,
        font,
        STATUS,
        layout.status_top,
        layout.status_scale,
        START_TEXT,
        layout.status_left,
    );
    true
}

/// Redraw only the step line with milestones up to `step` lit. The first frame
/// must already be on screen; this is the one repaint a milestone costs.
pub fn mark(screen: &Screen, step: SplashStep) -> bool {
    if !ENABLED || !available(screen) {
        return false;
    }
    let Some(font) = load_font() else {
        return false;
    };
    let layout = layout(screen, font);
    draw_progress(screen, &layout, step);
    true
}

/// Clear the complete framebuffer, padding pixels included. Called after the
/// last step so no splash pixel remains behind the normal boot console.
pub fn clear(screen: &Screen) -> bool {
    if !available(screen) {
        return false;
    }
    fill_screen(screen, 0);
    true
}

#[derive(Clone, Copy)]
struct Font {
    width: i64,
    height: i64,
    first: u8,
    count: u8,
    pixels: &'static [u8],
}

fn load_font() -> Option<Font> {
    if FONT.len() < FONT_HEADER || FONT[..8] != FONT_MAGIC[..] {
        return None;
    }
    let width = FONT[8] as u32;
    let height = FONT[9] as u32;
    let first = FONT[10];
    let count = FONT[11];
    if width == 0 || height == 0 || count == 0 {
        return None;
    }
    let expected = FONT_HEADER as u64 + count as u64 * width as u64 * height as u64;
    if FONT.len() as u64 != expected {
        return None;
    }
    Some(Font {
        width: width as i64,
        height: height as i64,
        first,
        count,
        pixels: &FONT[FONT_HEADER..],
    })
}

struct Layout {
    width: i64,
    mark_radius: i64,
    mark_center_y: i64,
    title_scale: i64,
    title_top: i64,
    title_left: i64,
    status_scale: i64,
    status_top: i64,
    status_left: i64,
    line_left: i64,
    line_top: i64,
    line_height: i64,
    segment_width: i64,
    segment_gap: i64,
}

fn layout(screen: &Screen, font: Font) -> Layout {
    let w = screen.width as i64;
    let h = screen.height as i64;
    let title_unit_width = font.width * TITLE.len() as i64;
    let scale_x = (w * 46 / 100) / title_unit_width.max(1);
    let scale_y = (h * 26 / 100) / font.height.max(1);
    let title_scale = scale_x.min(scale_y).clamp(1, 6);
    let status_scale = (title_scale / 2).clamp(1, 2);

    let title_width = title_unit_width * title_scale;
    let title_height = font.height * title_scale;
    let status_width = font.width * STATUS.len() as i64 * status_scale;

    let mark_radius = (title_height * 28 / 100).max(6);
    let gap_after_mark = (title_height * 30 / 100).max(8);
    let gap_after_title = (title_height * 26 / 100).max(8);
    let gap_after_line = (title_height * 30 / 100).max(8);
    let line_height = (title_height / 28).clamp(2, 4);
    let line_width = ((title_width * 85 / 100).max(status_width)).min(w * 86 / 100);
    let segment_gap = (line_height * 2).max(4);
    let segments = SplashStep::COUNT as i64;
    let segment_width = ((line_width - segment_gap * (segments - 1)) / segments).max(1);
    let line_width = segment_width * segments + segment_gap * (segments - 1);

    let total = mark_radius * 2
        + gap_after_mark
        + title_height
        + gap_after_title
        + line_height
        + gap_after_line
        + font.height * status_scale;
    let top = ((h - total) / 2).max(0);
    let mark_center_y = top + mark_radius;
    let title_top = mark_center_y + mark_radius + gap_after_mark;
    let line_top = title_top + title_height + gap_after_title;
    let status_top = line_top + line_height + gap_after_line;

    Layout {
        width: w,
        mark_radius,
        mark_center_y,
        title_scale,
        title_top,
        title_left: ((w - title_width) / 2).max(0),
        status_scale,
        status_top,
        status_left: ((w - status_width) / 2).max(0),
        line_left: ((w - line_width) / 2).max(0),
        line_top,
        line_height,
        segment_width,
        segment_gap,
    }
}

fn draw_mark(screen: &Screen, layout: &Layout) {
    let cx = layout.width / 2;
    let cy = layout.mark_center_y;
    let radius = layout.mark_radius;
    fill_diamond(screen, cx, cy, radius, ACCENT);
    fill_diamond(screen, cx, cy, radius * 54 / 100, BACKGROUND);
    fill_diamond(screen, cx, cy, radius * 22 / 100, ACCENT);
}

fn draw_progress(screen: &Screen, layout: &Layout, step: SplashStep) {
    let reached = step.reached() as i64;
    let mut index = 0i64;
    while index < SplashStep::COUNT as i64 {
        let left = layout.line_left + index * (layout.segment_width + layout.segment_gap);
        let color = if index < reached {
            ACCENT
        } else {
            TRACK_COLOR
        };
        fill_rect(
            screen,
            left,
            layout.line_top,
            layout.segment_width,
            layout.line_height,
            color,
        );
        index += 1;
    }
}

fn draw_text(
    screen: &Screen,
    font: Font,
    text: &[u8],
    top: i64,
    scale: i64,
    color: u32,
    left: i64,
) {
    let glyph_bytes = (font.width * font.height) as usize;
    let mut column = 0i64;
    for &byte in text {
        if byte >= font.first && byte < font.first.saturating_add(font.count) {
            let glyph = (byte - font.first) as usize;
            let origin_x = left + column * font.width * scale;
            let mut row = 0i64;
            while row < font.height {
                let mut x = 0i64;
                while x < font.width {
                    let index = glyph * glyph_bytes + (row * font.width + x) as usize;
                    let alpha = font.pixels[index];
                    if alpha != 0 {
                        let blended = blend(BACKGROUND, color, alpha);
                        fill_rect(
                            screen,
                            origin_x + x * scale,
                            top + row * scale,
                            scale,
                            scale,
                            blended,
                        );
                    }
                    x += 1;
                }
                row += 1;
            }
        }
        column += 1;
    }
}

fn fill_rect(screen: &Screen, left: i64, top: i64, width: i64, height: i64, rgb: u32) {
    if width <= 0 || height <= 0 {
        return;
    }
    let raw = encode(screen, rgb);
    let right = (left + width).min(screen.width as i64);
    let bottom = (top + height).min(screen.height as i64);
    let mut y = top.max(0);
    while y < bottom {
        let mut x = left.max(0);
        while x < right {
            write_pixel(screen, x as u32, y as u32, raw);
            x += 1;
        }
        y += 1;
    }
}

fn fill_diamond(screen: &Screen, cx: i64, cy: i64, radius: i64, rgb: u32) {
    if radius <= 0 {
        return;
    }
    let raw = encode(screen, rgb);
    let mut dy = -radius;
    while dy <= radius {
        let half = radius - dy.abs();
        let y = cy + dy;
        if y >= 0 && y < screen.height as i64 {
            let mut x = cx - half;
            let end = cx + half;
            while x <= end {
                if x >= 0 && x < screen.width as i64 {
                    write_pixel(screen, x as u32, y as u32, raw);
                }
                x += 1;
            }
        }
        dy += 1;
    }
}

fn fill_screen(screen: &Screen, rgb: u32) {
    let raw = encode(screen, rgb);
    let stride = screen.stride as u64;
    let mut y = 0u32;
    while y < screen.height {
        let row = screen.base + y as u64 * stride * 4;
        let mut x = 0u32;
        while x < screen.stride {
            let address = row + x as u64 * 4;
            // SAFETY: `available` verified stride * height * 4 fits inside
            // both the surface length and the address space.
            unsafe {
                core::ptr::write_volatile(address as *mut u32, raw);
            }
            x += 1;
        }
        y += 1;
    }
}

fn write_pixel(screen: &Screen, x: u32, y: u32, raw: u32) {
    if x >= screen.width || y >= screen.height {
        return;
    }
    let offset = (y as u64 * screen.stride as u64 + x as u64) * 4;
    // SAFETY: `x` and `y` are inside the visible area and `available`
    // verified the full stride range.
    unsafe {
        core::ptr::write_volatile((screen.base + offset) as *mut u32, raw);
    }
}

fn blend(background: u32, foreground: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return foreground & 0x00FF_FFFF;
    }
    let base = alpha as u32;
    let inverse = 255 - base;
    let red = ((((foreground >> 16) & 0xFF) * base + ((background >> 16) & 0xFF) * inverse + 127) / 255) & 0xFF;
    let green = ((((foreground >> 8) & 0xFF) * base + ((background >> 8) & 0xFF) * inverse + 127) / 255) & 0xFF;
    let blue = (((foreground & 0xFF) * base + (background & 0xFF) * inverse + 127) / 255) & 0xFF;
    (red << 16) | (green << 8) | blue
}

fn encode(screen: &Screen, rgb: u32) -> u32 {
    let red = ((rgb >> 16) & 0xFF) as u8;
    let green = ((rgb >> 8) & 0xFF) as u8;
    let blue = (rgb & 0xFF) as u8;
    match screen.format {
        0 => red as u32 | (green as u32) << 8 | (blue as u32) << 16,
        1 => blue as u32 | (green as u32) << 8 | (red as u32) << 16,
        2 => {
            mask_channel(screen.mask[0], red)
                | mask_channel(screen.mask[1], green)
                | mask_channel(screen.mask[2], blue)
        }
        _ => 0,
    }
}

fn mask_channel(mask: u32, value: u8) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let max = if bits >= 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    let scaled = ((value as u64 * max as u64 + 127) / 255) as u32;
    (scaled << shift) & mask
}
