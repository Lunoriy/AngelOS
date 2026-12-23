//! Static monochrome desktop pixels and the legacy BMP decoder.

use alloc::vec::Vec;

pub mod h264;
pub mod video;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod runtime;
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod player;

/// The desktop image on the boot volume.
///
/// The name is 8.3 on purpose: the boot-volume reader resolves short FAT names
/// only, so a long name would never be found.
pub const WALLPAPER_FILE: &str = "WALL.BMP";

/// The H.264/MP4 wallpaper on the boot volume (8.3 name).
pub const WALLPAPER_MP4_FILE: &str = "WALL.MP4";

/// Largest source bitmap accepted, in pixels. Equal to the compositor's own
/// limit, so an image that fits here fits the screen surface too.
pub const MAX_SOURCE_PIXELS: i64 = 4096 * 2304;

/// Convert a desktop pixel to neutral grey while preserving its alpha.
pub fn grayscale(pixel: u32) -> u32 {
    let red = (pixel >> 16) & 255;
    let green = (pixel >> 8) & 255;
    let blue = pixel & 255;
    let value = (54 * red + 183 * green + 19 * blue + 128) >> 8;
    (pixel & 0xFF00_0000) | (value << 16) | (value << 8) | value
}

/// 8x8 ordered dither thresholds, 0..64: they hide the bands of a dark gradient.
pub const DITHER: [[u8; 8]; 8] = [
    [0, 32, 8, 40, 2, 34, 10, 42],
    [48, 16, 56, 24, 50, 18, 58, 26],
    [12, 44, 4, 36, 14, 46, 6, 38],
    [60, 28, 52, 20, 62, 30, 54, 22],
    [3, 35, 11, 43, 1, 33, 9, 41],
    [51, 19, 59, 27, 49, 17, 57, 25],
    [15, 47, 7, 39, 13, 45, 5, 37],
    [63, 31, 55, 23, 61, 29, 53, 21],
];

/// Static monochrome backdrop: a wide soft light from the upper middle.
pub fn static_pixel(x: i32, y: i32, width: i32, height: i32) -> u32 {
    let (width, height) = (width.max(1) as i64, height.max(1) as i64);
    // Squared distance from the light, 0..=1024 at one screen width.
    let (dx, dy) = ((x as i64 - width / 2) * 1024 / width, (y as i64 - height / 5) * 1024 / width);
    let far = (dx * dx + dy * dy) / 512;
    // Shade in 1/64 steps: 52 at the light, 10 far away.
    let fine = 10 * 64 + 42 * 64 * 256 / (256 + far * 2);
    let shade = ((fine + DITHER[(y & 7) as usize][(x & 7) as usize] as i64) / 64).clamp(8, 60) as u32;
    0xFF00_0000 | (shade << 16) | (shade << 8) | shade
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

/// Scale the bitmap to cover the whole screen and cut what is too wide or too
/// tall, the same amount on both sides.
///
/// Bilinear in 1/256 steps, then rounded with the ordered pattern, so a small
/// picture has neither blocks nor bands. The result is gray, like every system
/// pixel. Returns `None` for an impossible geometry or a refused allocation.
pub fn cover_screen(bitmap: &Bitmap, screen_width: i32, screen_height: i32) -> Option<Vec<u32>> {
    let (width, height) = (bitmap.width as i64, bitmap.height as i64);
    let (sw, sh) = (screen_width as i64, screen_height as i64);
    if width <= 0 || height <= 0 || sw <= 0 || sh <= 0 || bitmap.pixels.len() as i64 != width * height {
        return None;
    }
    // Source part that is shown, in 1/256 pixels.
    let (part_width, part_height) = if width * sh >= height * sw {
        ((height * 256 * sw / sh).max(1), height * 256)
    } else {
        (width * 256, (width * 256 * sh / sw).max(1))
    };
    let (left, top) = ((width * 256 - part_width) / 2, (height * 256 - part_height) / 2);
    // Sample at pixel centres and stay inside the picture.
    let sample = |at: i64, part: i64, start: i64, screen: i64, limit: i64| {
        let position = (start + (2 * at + 1) * part / (2 * screen) - 128).clamp(0, (limit - 1) * 256);
        let first = position / 256;
        (first as usize, (first + 1).min(limit - 1) as usize, (position % 256) as u32)
    };
    let mut screen = Vec::new();
    screen.try_reserve_exact((sw * sh) as usize).ok()?;
    let mut columns = Vec::new();
    columns.try_reserve_exact(sw as usize).ok()?;
    columns.extend((0..sw).map(|x| sample(x, part_width, left, sw, width)));
    for y in 0..sh {
        let (y0, y1, fy) = sample(y, part_height, top, sh, height);
        let upper = &bitmap.pixels[y0 * width as usize..][..width as usize];
        let lower = &bitmap.pixels[y1 * width as usize..][..width as usize];
        for (x, (x0, x1, fx)) in columns.iter().enumerate() {
            let mix = |row: &[u32]| luma(row[*x0]) * (256 - fx) + luma(row[*x1]) * fx;
            // 16 fraction bits; the threshold is one of 64 steps of one shade.
            let value = mix(upper) * (256 - fy) + mix(lower) * fy;
            let threshold = DITHER[(y & 7) as usize][x & 7] as u32 * 1024 + 512;
            let shade = ((value + threshold) >> 16).min(255);
            screen.push(0xFF00_0000 | shade * 0x01_0101);
        }
    }
    Some(screen)
}

/// Brightness of a pixel, 0..=255.
fn luma(pixel: u32) -> u32 {
    (54 * ((pixel >> 16) & 255) + 183 * ((pixel >> 8) & 255) + 19 * (pixel & 255) + 128) / 256
}
