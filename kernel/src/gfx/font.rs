//! High-resolution anti-aliased text for the desktop, terminal and boot.
//!
//! The atlases are generated on the host by `scripts/gen-font-hd.py`: Inter for
//! the desktop, JetBrains Mono for the terminal and Aileron for the boot title.
//! Every glyph carries 8-bit coverage, so text is smooth at its native size
//! instead of being scaled from a 1-bit bitmap. Each glyph has its own advance width; the mono atlas uses one fixed
//! advance so the terminal grid stays exact.

use super::{Rect, Surface};

/// Body text for menus, windows, the top bar and the login card.
pub static UI_DATA: &[u8] = include_bytes!("../../../assets/font/angel-ui.fnt");
/// Captions, table headers and hints.
pub static SMALL_DATA: &[u8] = include_bytes!("../../../assets/font/angel-small.fnt");
/// Window and page headings.
pub static TITLE_DATA: &[u8] = include_bytes!("../../../assets/font/angel-title.fnt");
/// Clock, calculator and score digits.
pub static BIG_DATA: &[u8] = include_bytes!("../../../assets/font/angel-big.fnt");
/// Fixed-cell text for the terminal and the boot log.
pub static MONO_DATA: &[u8] = include_bytes!("../../../assets/font/angel-mono.fnt");
/// Large proportional face for the boot banner and menu title.
pub static DISPLAY_DATA: &[u8] = include_bytes!("../../../assets/font/angel-display.fnt");

/// Cell width of the mono atlas, in pixels.
pub const MONO_WIDTH: i32 = 10;
/// Cell height of the mono atlas, in pixels.
pub const MONO_HEIGHT: i32 = 22;
/// Line height of the UI atlas, in pixels.
pub const UI_LINE: i32 = 24;
/// Line height of the small atlas, in pixels.
pub const SMALL_LINE: i32 = 18;
/// Line height of the title atlas, in pixels.
pub const TITLE_LINE: i32 = 30;
/// Line height of the big atlas, in pixels.
pub const BIG_LINE: i32 = 56;
/// Height of the display atlas, in pixels.
pub const DISPLAY_HEIGHT: i32 = 92;

const MAGIC: &[u8; 8] = b"ANGLADV1";
const HEADER: usize = 12;

#[derive(Clone, Copy)]
pub struct Font {
    pub width: i32,
    pub height: i32,
    pub first: u8,
    pub count: u8,
    advances: &'static [u8],
    pixels: &'static [u8],
}

fn parse(data: &'static [u8]) -> Font {
    if data.len() < HEADER || &data[..8] != MAGIC {
        return Font { width: 0, height: 0, first: 32, count: 0, advances: &[], pixels: &[] };
    }
    let width = data[8] as usize;
    let height = data[9] as usize;
    let first = data[10];
    let count = data[11] as usize;
    let table = HEADER + count;
    let cells = count * width * height;
    if width == 0 || height == 0 || count == 0 || data.len() < table + cells {
        return Font { width: 0, height: 0, first: 32, count: 0, advances: &[], pixels: &[] };
    }
    Font {
        width: width as i32,
        height: height as i32,
        first,
        count: count as u8,
        advances: &data[HEADER..table],
        pixels: &data[table..table + cells],
    }
}

/// The proportional body font.
pub fn ui() -> Font {
    parse(UI_DATA)
}

/// The caption font.
pub fn small() -> Font {
    parse(SMALL_DATA)
}

/// The heading font.
pub fn title() -> Font {
    parse(TITLE_DATA)
}

/// The large digit font.
pub fn big() -> Font {
    parse(BIG_DATA)
}

/// The fixed-cell terminal and boot-log font.
pub fn mono() -> Font {
    parse(MONO_DATA)
}

/// The large boot display font.
pub fn display() -> Font {
    parse(DISPLAY_DATA)
}

impl Font {
    fn glyph(&self, byte: u8) -> Option<&'static [u8]> {
        if self.count == 0 || byte < self.first {
            return None;
        }
        let index = (byte - self.first) as usize;
        if index >= self.count as usize {
            return None;
        }
        let size = (self.width * self.height) as usize;
        let start = index * size;
        self.pixels.get(start..start + size)
    }

    fn advance(&self, byte: u8) -> i32 {
        if self.count == 0 || byte < self.first {
            return 0;
        }
        let index = (byte - self.first) as usize;
        if index >= self.count as usize {
            return 0;
        }
        let value = self.advances.get(index).copied().unwrap_or(self.width as u8);
        if value == 0 { self.width } else { value as i32 }
    }

    /// Width of a run of text in pixels.
    pub fn text_width(&self, text: &str) -> i32 {
        text.bytes().map(|byte| self.advance(byte)).sum()
    }

    /// One cell width for a single byte.
    pub fn cell_width(&self, byte: u8) -> i32 {
        self.advance(byte)
    }
}

/// Straight-alpha source-over of one glyph coverage value over the destination
/// pixel. A full pixel is written opaque, so text stays sharp on a
/// half-transparent surface; edge pixels keep the right coverage over what is
/// behind them.
pub(super) fn blend_ink(dest: u32, color: u32, alpha: u8) -> u32 {
    if alpha == 0 {
        return dest;
    }
    let source_alpha = alpha as u32;
    let dest_alpha = (dest >> 24) & 0xFF;
    if source_alpha == 255 || dest_alpha == 255 {
        let base = source_alpha;
        let inverse = 255 - base;
        let red = (((color >> 16) & 0xFF) * base + ((dest >> 16) & 0xFF) * inverse + 127) / 255;
        let green = (((color >> 8) & 0xFF) * base + ((dest >> 8) & 0xFF) * inverse + 127) / 255;
        let blue = ((color & 0xFF) * base + (dest & 0xFF) * inverse + 127) / 255;
        let out_alpha = if dest_alpha == 255 { 255 } else { source_alpha };
        return (out_alpha << 24) | ((red & 0xFF) << 16) | ((green & 0xFF) << 8) | (blue & 0xFF);
    }
    let scaled_dest = dest_alpha * (255 - source_alpha) / 255;
    let out_alpha = source_alpha + scaled_dest;
    if out_alpha == 0 {
        return dest;
    }
    let red = (((color >> 16) & 0xFF) * source_alpha + ((dest >> 16) & 0xFF) * scaled_dest + out_alpha / 2) / out_alpha;
    let green = (((color >> 8) & 0xFF) * source_alpha + ((dest >> 8) & 0xFF) * scaled_dest + out_alpha / 2) / out_alpha;
    let blue = ((color & 0xFF) * source_alpha + (dest & 0xFF) * scaled_dest + out_alpha / 2) / out_alpha;
    (out_alpha.min(255) << 24) | ((red & 0xFF) << 16) | ((green & 0xFF) << 8) | (blue & 0xFF)
}

/// Draw one byte at `(x, top)` clipped to `clip` and return its advance.
pub fn draw_byte(surface: &mut Surface, font: Font, x: i32, top: i32, byte: u8, color: u32, clip: Rect) -> i32 {
    let advance = font.advance(byte);
    let Some(glyph) = font.glyph(byte) else {
        return advance;
    };
    if font.width == 0 || font.height == 0 {
        return advance;
    }
    let bounds = Rect::new(0, 0, surface.width, surface.height).intersect(&clip);
    let right = (x + font.width).min(bounds.right());
    let bottom = (top + font.height).min(bounds.bottom());
    let left = x.max(bounds.x);
    let start_y = top.max(bounds.y);
    if left >= right || start_y >= bottom {
        return advance;
    }
    for py in start_y..bottom {
        let row = (py - top) as usize * font.width as usize;
        let line = py as usize * surface.width as usize;
        for px in left..right {
            let alpha = glyph[row + (px - x) as usize];
            if alpha == 0 {
                continue;
            }
            let index = line + px as usize;
            let dest = surface.pixels[index];
            surface.pixels[index] = blend_ink(dest, color, alpha);
        }
    }
    surface.invalidate(Rect::new(left, start_y, right - left, bottom - start_y));
    advance
}

/// Draw a run of text with the font's own advances, clipped to `clip`.
pub fn draw_clipped(surface: &mut Surface, font: Font, x: i32, y: i32, text: &str, color: u32, clip: Rect) {
    let bounds = Rect::new(0, 0, surface.width, surface.height).intersect(&clip);
    let mut pen = x;
    for byte in text.bytes() {
        let advance = font.advance(byte);
        if pen >= bounds.right() {
            break;
        }
        if pen + advance > bounds.x {
            draw_byte(surface, font, pen, y, byte, color, bounds);
        }
        pen += advance;
    }
}

/// Draw a run of text clipped to the surface bounds.
pub fn draw(surface: &mut Surface, font: Font, x: i32, y: i32, text: &str, color: u32) {
    let clip = Rect::new(0, 0, surface.width, surface.height);
    draw_clipped(surface, font, x, y, text, color, clip);
}

/// Right-aligned run of text ending at `right`.
pub fn draw_right(surface: &mut Surface, font: Font, right: i32, y: i32, text: &str, color: u32) {
    draw(surface, font, right - font.text_width(text), y, text, color);
}

/// Centred run of text inside `left..right`.
pub fn draw_centred(surface: &mut Surface, font: Font, left: i32, right: i32, y: i32, text: &str, color: u32) {
    draw(surface, font, left + (right - left - font.text_width(text)) / 2, y, text, color);
}

/// Longest prefix of `text` that fits `width` pixels, with `..` when it is cut.
pub fn fit(font: Font, text: &str, width: i32) -> alloc::string::String {
    if font.text_width(text) <= width {
        return alloc::string::String::from(text);
    }
    let dots = font.text_width("..");
    let mut used = 0;
    let mut out = alloc::string::String::new();
    for character in text.chars() {
        let mut bytes = [0u8; 4];
        let advance = font.text_width(character.encode_utf8(&mut bytes));
        if used + advance + dots > width {
            break;
        }
        used += advance;
        out.push(character);
    }
    out.push_str("..");
    out
}
