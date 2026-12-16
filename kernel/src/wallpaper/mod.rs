//! ANGEL WALLPAPER — the desktop image behind every window.
//!
//! The compositor paints one opaque full-screen surface before it blends any
//! window on top of it. This module turns a file into that surface: it decodes
//! a 24-bit uncompressed BMP and scales it to the screen while it keeps the
//! aspect ratio. `boot.rs` does the rest, reading the file from the boot volume.
//!
//! BMP is the one raster format the tree decodes without a crate: no Huffman
//! code, no colour transform, no palette. Anything the reader does not support
//! is refused with a reason, and the caller keeps the flat background colour.
//!
//! Nothing here depends on the kernel, so `tests/gfx.rs` compiles this file as
//! it is.

use alloc::vec::Vec;

/// The desktop image on the boot volume.
///
/// The name is 8.3 on purpose: the boot-volume reader resolves short FAT names
/// only, so a long name would never be found.
pub const WALLPAPER_FILE: &str = "WALL.BMP";

/// Largest source bitmap accepted, in pixels. Equal to the compositor's own
/// limit, so an image that fits here fits the screen surface too.
pub const MAX_SOURCE_PIXELS: i64 = 4096 * 2304;

/// Convert a desktop pixel to neutral grey while preserving its alpha.
pub fn grayscale(pixel: u32) -> u32 {
    let red = (pixel >> 16) & 255;
    let green = (pixel >> 8) & 255;
    let blue = pixel & 255;
    let value = (77 * red + 150 * green + 29 * blue + 128) >> 8;
    (pixel & 0xFF00_0000) | (value << 16) | (value << 8) | value
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod boot;

/// Why a file is not a wallpaper this kernel can draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BmpError {
    /// Short file, not even a BMP header.
    TooShort,
    /// The `BM` signature is missing.
    NotBmp,
    /// A header field is missing, out of range or not a plain image.
    BadHeader,
    /// Not 24 bits per pixel.
    WrongBitDepth,
    /// A compression the reader does not implement.
    UnsupportedCompression,
    /// More pixels than the compositor can hold.
    BadSize,
    /// The file ends before its last pixel row.
    Truncated,
}

impl BmpError {
    /// One short phrase, for the single boot log line.
    pub fn message(self) -> &'static str {
        match self {
            BmpError::TooShort => "file too short for a BMP header",
            BmpError::NotBmp => "not a BMP file",
            BmpError::BadHeader => "unusable BMP header",
            BmpError::WrongBitDepth => "not a 24-bit BMP",
            BmpError::UnsupportedCompression => "compressed BMP",
            BmpError::BadSize => "image larger than the screen surface",
            BmpError::Truncated => "BMP file is truncated",
        }
    }
}

/// A decoded image: `0xFFRRGGBB` pixels, top row first, no padding.
pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u32>,
}

/// Little-endian field readers. Every offset is checked by the caller against
/// the file length before the read, so none of these can index past the end.
fn le_u16(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn le_u32(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn le_i32(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// Decode a 24-bit uncompressed BMP.
///
/// Only the one layout the kernel supports is accepted: a `BITMAPINFOHEADER`
/// (or a larger header) with 1 plane, 24 bits per pixel and `BI_RGB`. The rows
/// may be bottom-up, which is the normal case, or top-down with a negative
/// height. The row stride is four-byte aligned, which matters for an odd width.
///
/// Every check runs before an allocation, so a malformed file is refused and
/// the heap never sees a size taken from the file.
pub fn decode_bmp(bytes: &[u8]) -> Result<Bitmap, BmpError> {
    // File header (14 bytes) plus at least the 40 bytes of the info header.
    if bytes.len() < 54 {
        return Err(BmpError::TooShort);
    }
    if &bytes[0..2] != b"BM" {
        return Err(BmpError::NotBmp);
    }
    let data_offset = le_u32(bytes, 10) as usize;
    let header_size = le_u32(bytes, 14) as usize;
    if header_size < 40 || 14 + header_size > bytes.len() {
        return Err(BmpError::BadHeader);
    }
    let width = le_i32(bytes, 18);
    let stored_height = le_i32(bytes, 22);
    let planes = le_u16(bytes, 26);
    let depth = le_u16(bytes, 28);
    let compression = le_u32(bytes, 30);
    if planes != 1 || width <= 0 || stored_height == 0 || stored_height == i32::MIN {
        return Err(BmpError::BadHeader);
    }
    if depth != 24 {
        return Err(BmpError::WrongBitDepth);
    }
    if compression != 0 {
        return Err(BmpError::UnsupportedCompression);
    }
    let top_down = stored_height < 0;
    let height = stored_height.abs();
    let pixels = width as i64 * height as i64;
    if pixels <= 0 || pixels > MAX_SOURCE_PIXELS {
        return Err(BmpError::BadSize);
    }
    if data_offset < 14 + header_size {
        return Err(BmpError::BadHeader);
    }
    // Rows are padded to a four-byte boundary: an odd width leaves one to three
    // spare bytes at the end of every row, which are never pixels.
    let stride = (width as usize * 3 + 3) & !3usize;
    let needed = stride.checked_mul(height as usize).ok_or(BmpError::BadSize)?;
    if data_offset > bytes.len() || bytes.len() - data_offset < needed {
        return Err(BmpError::Truncated);
    }

    let count = pixels as usize;
    let mut out = Vec::new();
    if out.try_reserve_exact(count).is_err() {
        return Err(BmpError::BadSize);
    }
    out.resize(count, 0);
    for y in 0..height as usize {
        // A bottom-up file stores the last row first, which is the normal case.
        let source_row = if top_down {
            y
        } else {
            height as usize - 1 - y
        };
        let base = data_offset + source_row * stride;
        let destination = y * width as usize;
        for x in 0..width as usize {
            let at = base + x * 3;
            let blue = bytes[at] as u32;
            let green = bytes[at + 1] as u32;
            let red = bytes[at + 2] as u32;
            out[destination + x] = 0xFF00_0000 | (red << 16) | (green << 8) | blue;
        }
    }
    Ok(Bitmap {
        width,
        height,
        pixels: out,
    })
}

/// Size of `width x height` fitted into `screen_width x screen_height` with the
/// aspect ratio kept: the larger side decides, the smaller one follows.
pub fn fitted_size(
    width: i32,
    height: i32,
    screen_width: i32,
    screen_height: i32,
) -> Option<(i32, i32)> {
    if width <= 0 || height <= 0 || screen_width <= 0 || screen_height <= 0 {
        return None;
    }
    let (w, h) = (width as i64, height as i64);
    let (sw, sh) = (screen_width as i64, screen_height as i64);
    if w * sh >= h * sw {
        // Not taller than the screen: the width decides, the height follows.
        let fitted = (h * sw / w).clamp(1, sh);
        Some((screen_width, fitted as i32))
    } else {
        let fitted = (w * sh / h).clamp(1, sw);
        Some((fitted as i32, screen_height))
    }
}

/// Scale the bitmap to fill the screen as far as the aspect ratio allows and
/// centre the result on the flat background colour, which is the letterbox.
///
/// Nearest neighbour, integer only: the picture is opaque, so the desktop
/// surface needs no alpha work. Returns `None` for an impossible geometry or a
/// refused allocation.
pub fn fit_to_screen(
    bitmap: &Bitmap,
    screen_width: i32,
    screen_height: i32,
    background: u32,
) -> Option<Vec<u32>> {
    let count = (screen_width as i64).checked_mul(screen_height as i64)?;
    if count <= 0 {
        return None;
    }
    let (dst_width, dst_height) =
        fitted_size(bitmap.width, bitmap.height, screen_width, screen_height)?;
    let mut screen = Vec::new();
    if screen.try_reserve_exact(count as usize).is_err() {
        return None;
    }
    screen.resize(count as usize, background);
    let left = (screen_width - dst_width) / 2;
    let top = (screen_height - dst_height) / 2;
    for y in 0..dst_height {
        let source_y = (y as i64 * bitmap.height as i64 / dst_height as i64) as usize;
        let row = (top + y) as usize * screen_width as usize;
        let source_row = source_y * bitmap.width as usize;
        for x in 0..dst_width {
            let source_x = (x as i64 * bitmap.width as i64 / dst_width as i64) as usize;
            screen[row + (left + x) as usize] = bitmap.pixels[source_row + source_x];
        }
    }
    Some(screen)
}
