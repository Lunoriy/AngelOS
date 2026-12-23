//! BMP and PNG decoding for the native browser, with a small zlib inflater.
//!
//! PNG support covers non-interlaced 8-bit palette, grayscale, RGB, RGBA and
//! grayscale+alpha images (plus 1/2/4-bit grayscale and palette and 16-bit
//! samples reduced to 8 bits). BMP support covers 1/4/8-bit palettes, 16-bit
//! 5-5-5, 24-bit BGR and 32-bit BGRA, bottom-up and top-down. Every decoder is
//! bounded and returns an error instead of guessing on malformed input.

use alloc::vec;
use alloc::vec::Vec;

#[path = "jpeg.rs"]
mod jpeg;
#[path = "gif.rs"]
mod gif;

pub const MAX_DIMENSION: u32 = 8192;
pub const MAX_PIXELS: usize = 3_900_000;
const MAX_INFLATE: usize = 15_700_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    /// Row-major, top-down, `0xAARRGGBB`.
    pub pixels: Vec<u32>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageError {
    Unsupported,
    Malformed,
    TooLarge,
    Truncated,
    BadCrc,
    BadZlib,
    BadFilter,
}

impl ImageError {
    pub fn text(&self) -> &'static str {
        match self {
            ImageError::Unsupported => "unsupported image format",
            ImageError::Malformed => "malformed image",
            ImageError::TooLarge => "image is too large",
            ImageError::Truncated => "image is truncated",
            ImageError::BadCrc => "image checksum mismatch",
            ImageError::BadZlib => "image compression stream is invalid",
            ImageError::BadFilter => "image filter is invalid",
        }
    }
}

pub fn decode(bytes: &[u8]) -> Result<Image, ImageError> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)
    } else if bytes.starts_with(b"BM") {
        decode_bmp(bytes)
    } else if bytes.starts_with(&[0xff, 0xd8]) {
        jpeg::decode_jpeg(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        gif::decode_gif(bytes)
    } else {
        Err(ImageError::Unsupported)
    }
}

pub fn decode_jpeg(bytes: &[u8]) -> Result<Image, ImageError> {
    jpeg::decode_jpeg(bytes)
}

pub fn decode_gif(bytes: &[u8]) -> Result<Image, ImageError> {
    gif::decode_gif(bytes)
}

// ---------------------------------------------------------------------------
// BMP
// ---------------------------------------------------------------------------

fn le_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes = data.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([bytes[0], bytes[1]]))
}

fn le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn le_i32(data: &[u8], offset: usize) -> Option<i32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub fn decode_bmp(data: &[u8]) -> Result<Image, ImageError> {
    if data.len() < 26 || &data[..2] != b"BM" {
        return Err(ImageError::Malformed);
    }
    let pixel_offset = le_u32(data, 10).ok_or(ImageError::Malformed)? as usize;
    let dib_size = le_u32(data, 14).ok_or(ImageError::Malformed)? as usize;
    if dib_size < 12 || 14 + dib_size > data.len() {
        return Err(ImageError::Malformed);
    }
    let (width, height_raw, bpp, compression, colors_used, palette_entry_size) = if dib_size == 12 {
        let width = le_u16(data, 18).ok_or(ImageError::Malformed)? as i32;
        let height = le_u16(data, 20).ok_or(ImageError::Malformed)? as i32;
        let bpp = le_u16(data, 24).ok_or(ImageError::Malformed)?;
        (width, height, bpp, 0u32, 0u32, 3usize)
    } else {
        let width = le_i32(data, 18).ok_or(ImageError::Malformed)?;
        let height = le_i32(data, 22).ok_or(ImageError::Malformed)?;
        let bpp = le_u16(data, 28).ok_or(ImageError::Malformed)?;
        let compression = le_u32(data, 30).ok_or(ImageError::Malformed)?;
        let colors_used = if dib_size >= 40 {
            le_u32(data, 46).unwrap_or(0)
        } else {
            0
        };
        (width, height, bpp, compression, colors_used, 4usize)
    };
    if width <= 0 || height_raw == 0 || height_raw == i32::MIN {
        return Err(ImageError::Malformed);
    }
    let width = width as u32;
    let top_down = height_raw < 0;
    let height = height_raw.unsigned_abs();
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(ImageError::TooLarge);
    }
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ImageError::TooLarge)?;
    if count > MAX_PIXELS {
        return Err(ImageError::TooLarge);
    }
    if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return Err(ImageError::Unsupported);
    }
    if compression != 0 && compression != 3 {
        return Err(ImageError::Unsupported);
    }
    if compression == 3 && !matches!(bpp, 16 | 32) {
        return Err(ImageError::Unsupported);
    }

    let palette_offset = 14 + dib_size;
    let mut palette: Vec<u32> = Vec::new();
    if bpp <= 8 {
        let entries = if colors_used == 0 {
            1usize << bpp
        } else {
            colors_used as usize
        };
        let palette_bytes = entries
            .checked_mul(palette_entry_size)
            .ok_or(ImageError::TooLarge)?;
        if palette_offset + palette_bytes > data.len() {
            return Err(ImageError::Truncated);
        }
        palette.reserve(entries);
        for index in 0..entries {
            let at = palette_offset + index * palette_entry_size;
            let b = data[at];
            let g = data[at + 1];
            let r = data[at + 2];
            palette.push(0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32);
        }
    }

    let (mut r_mask, mut g_mask, mut b_mask, mut a_mask) = (0u32, 0u32, 0u32, 0u32);
    if compression == 3 {
        let mask_offset = if dib_size >= 52 {
            14 + 40
        } else {
            palette_offset
        };
        r_mask = le_u32(data, mask_offset).ok_or(ImageError::Malformed)?;
        g_mask = le_u32(data, mask_offset + 4).ok_or(ImageError::Malformed)?;
        b_mask = le_u32(data, mask_offset + 8).ok_or(ImageError::Malformed)?;
        if dib_size >= 56 {
            a_mask = le_u32(data, mask_offset + 12).unwrap_or(0);
        }
        if r_mask == 0 || g_mask == 0 || b_mask == 0 {
            return Err(ImageError::Malformed);
        }
    }

    let row_stride = ((width as usize * bpp as usize + 31) / 32) * 4;
    let pixel_bytes = row_stride
        .checked_mul(height as usize)
        .ok_or(ImageError::TooLarge)?;
    if pixel_offset
        .checked_add(pixel_bytes)
        .map(|end| end > data.len())
        .unwrap_or(true)
    {
        return Err(ImageError::Truncated);
    }

    let mut pixels = vec![0u32; count];
    for y in 0..height as usize {
        let source_row = if top_down {
            y
        } else {
            height as usize - 1 - y
        };
        let row = &data[pixel_offset + source_row * row_stride
            ..pixel_offset + (source_row + 1) * row_stride];
        for x in 0..width as usize {
            let pixel = match bpp {
                1 => {
                    let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
                    *palette.get(bit as usize).ok_or(ImageError::Malformed)?
                }
                4 => {
                    let byte = row[x / 2];
                    let index = if x % 2 == 0 { byte >> 4 } else { byte & 0x0f };
                    *palette.get(index as usize).ok_or(ImageError::Malformed)?
                }
                8 => *palette.get(row[x] as usize).ok_or(ImageError::Malformed)?,
                16 => {
                    let value = u16::from_le_bytes([row[x * 2], row[x * 2 + 1]]) as u32;
                    if compression == 3 {
                        pack_masked(value, r_mask, g_mask, b_mask, a_mask)
                    } else {
                        let r = (value >> 10) & 0x1f;
                        let g = (value >> 5) & 0x1f;
                        let b = value & 0x1f;
                        pack_rgb(
                            ((r * 255 + 15) / 31) as u8,
                            ((g * 255 + 15) / 31) as u8,
                            ((b * 255 + 15) / 31) as u8,
                            255,
                        )
                    }
                }
                24 => pack_rgb(row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255),
                _ => {
                    let value = u32::from_le_bytes([
                        row[x * 4],
                        row[x * 4 + 1],
                        row[x * 4 + 2],
                        row[x * 4 + 3],
                    ]);
                    if compression == 3 {
                        pack_masked(value, r_mask, g_mask, b_mask, a_mask)
                    } else {
                        pack_rgb(row[x * 4 + 2], row[x * 4 + 1], row[x * 4], 255)
                    }
                }
            };
            pixels[y * width as usize + x] = pixel;
        }
    }
    Ok(Image {
        width,
        height,
        pixels,
    })
}

fn pack_rgb(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

fn mask_channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 255;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let raw = (value & mask) >> shift;
    if bits >= 8 {
        (raw >> (bits - 8)) as u8
    } else {
        let max = (1u32 << bits) - 1;
        ((raw * 255 + max / 2) / max) as u8
    }
}

fn pack_masked(value: u32, r_mask: u32, g_mask: u32, b_mask: u32, a_mask: u32) -> u32 {
    let r = mask_channel(value, r_mask);
    let g = mask_channel(value, g_mask);
    let b = mask_channel(value, b_mask);
    let a = if a_mask == 0 {
        255
    } else {
        mask_channel(value, a_mask)
    };
    pack_rgb(r, g, b, a)
}

// ---------------------------------------------------------------------------
// PNG
// ---------------------------------------------------------------------------

fn be_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes = data.get(offset..offset + 4)?;
    Some(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub(crate) fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

struct PngHeader {
    width: u32,
    height: u32,
    bit_depth: u8,
    color_type: u8,
}

fn parse_ihdr(data: &[u8]) -> Result<PngHeader, ImageError> {
    if data.len() != 13 {
        return Err(ImageError::Malformed);
    }
    let width = be_u32(data, 0).ok_or(ImageError::Malformed)?;
    let height = be_u32(data, 4).ok_or(ImageError::Malformed)?;
    let bit_depth = data[8];
    let color_type = data[9];
    let compression = data[10];
    let filter = data[11];
    let interlace = data[12];
    if width == 0 || height == 0 {
        return Err(ImageError::Malformed);
    }
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(ImageError::TooLarge);
    }
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(ImageError::TooLarge)?;
    if count > MAX_PIXELS {
        return Err(ImageError::TooLarge);
    }
    if compression != 0 || filter != 0 {
        return Err(ImageError::Unsupported);
    }
    if interlace != 0 {
        return Err(ImageError::Unsupported);
    }
    let valid = match color_type {
        0 => matches!(bit_depth, 1 | 2 | 4 | 8 | 16),
        2 => matches!(bit_depth, 8 | 16),
        3 => matches!(bit_depth, 1 | 2 | 4 | 8),
        4 => matches!(bit_depth, 8 | 16),
        6 => matches!(bit_depth, 8 | 16),
        _ => false,
    };
    if !valid {
        return Err(ImageError::Unsupported);
    }
    Ok(PngHeader {
        width,
        height,
        bit_depth,
        color_type,
    })
}

pub fn decode_png(data: &[u8]) -> Result<Image, ImageError> {
    if data.len() < 8 || &data[..8] != b"\x89PNG\r\n\x1a\n" {
        return Err(ImageError::Malformed);
    }
    let mut pos = 8usize;
    let mut header: Option<PngHeader> = None;
    let mut idat: Vec<u8> = Vec::new();
    idat.try_reserve_exact(data.len()).map_err(|_| ImageError::TooLarge)?;
    let mut palette: Vec<u8> = Vec::new();
    let mut transparency: Vec<u8> = Vec::new();
    let mut saw_iend = false;
    while pos + 12 <= data.len() {
        let length = be_u32(data, pos).ok_or(ImageError::Truncated)? as usize;
        let kind = &data[pos + 4..pos + 8];
        let body_start = pos + 8;
        let body_end = body_start
            .checked_add(length)
            .ok_or(ImageError::TooLarge)?;
        if body_end + 4 > data.len() {
            return Err(ImageError::Truncated);
        }
        let expected_crc = be_u32(data, body_end).ok_or(ImageError::Truncated)?;
        if crc32(&data[pos + 4..body_end]) != expected_crc {
            return Err(ImageError::BadCrc);
        }
        let body = &data[body_start..body_end];
        match kind {
            b"IHDR" => {
                if header.is_some() {
                    return Err(ImageError::Malformed);
                }
                header = Some(parse_ihdr(body)?);
            }
            b"PLTE" => palette = body.to_vec(),
            b"tRNS" => transparency = body.to_vec(),
            b"IDAT" => {
                if idat.len().saturating_add(body.len()) > MAX_INFLATE {
                    return Err(ImageError::TooLarge);
                }
                idat.extend_from_slice(body);
            }
            b"IEND" => {
                saw_iend = true;
                break;
            }
            _ => {}
        }
        pos = body_end + 4;
    }
    let header = header.ok_or(ImageError::Malformed)?;
    if !saw_iend || idat.is_empty() {
        return Err(ImageError::Malformed);
    }
    let channels: usize = match header.color_type {
        0 => 1,
        2 => 3,
        3 => 1,
        4 => 2,
        6 => 4,
        _ => return Err(ImageError::Unsupported),
    };
    let bits_per_pixel = channels * header.bit_depth as usize;
    let row_bytes = (header.width as usize * bits_per_pixel + 7) / 8;
    let expected = (row_bytes + 1)
        .checked_mul(header.height as usize)
        .ok_or(ImageError::TooLarge)?;
    if expected > MAX_INFLATE {
        return Err(ImageError::TooLarge);
    }
    let raw = inflate_zlib(&idat, expected)?;
    if raw.len() < expected {
        return Err(ImageError::Truncated);
    }
    let bpp = ((bits_per_pixel + 7) / 8).max(1);
    let mut previous = vec![0u8; row_bytes];
    let mut rows = vec![0u8; row_bytes * header.height as usize];
    for y in 0..header.height as usize {
        let line = &raw[y * (row_bytes + 1)..(y + 1) * (row_bytes + 1)];
        let filter = line[0];
        let source = &line[1..];
        let mut row = vec![0u8; row_bytes];
        for i in 0..row_bytes {
            let left = if i >= bpp { row[i - bpp] } else { 0 };
            let up = previous[i];
            let up_left = if i >= bpp { previous[i - bpp] } else { 0 };
            row[i] = match filter {
                0 => source[i],
                1 => source[i].wrapping_add(left),
                2 => source[i].wrapping_add(up),
                3 => source[i].wrapping_add(((left as u16 + up as u16) / 2) as u8),
                4 => source[i].wrapping_add(paeth(left, up, up_left)),
                _ => return Err(ImageError::BadFilter),
            };
        }
        rows[y * row_bytes..(y + 1) * row_bytes].copy_from_slice(&row);
        previous = row;
    }

    let width = header.width as usize;
    let height = header.height as usize;
    let mut pixels = vec![0u32; width * height];
    for y in 0..height {
        let row = &rows[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..width {
            let pixel = match header.color_type {
                0 => {
                    let sample = sample_bits(row, x, header.bit_depth);
                    let gray = scale_sample(sample, header.bit_depth);
                    let mut alpha = 255u8;
                    if transparency.len() >= 2 {
                        let key = u16::from_be_bytes([transparency[0], transparency[1]]);
                        if sample == key as u32 {
                            alpha = 0;
                        }
                    }
                    pack_rgb(gray, gray, gray, alpha)
                }
                2 => {
                    let (r, g, b) = if header.bit_depth == 16 {
                        (
                            row[x * 6],
                            row[x * 6 + 2],
                            row[x * 6 + 4],
                        )
                    } else {
                        (row[x * 3], row[x * 3 + 1], row[x * 3 + 2])
                    };
                    let mut alpha = 255u8;
                    if transparency.len() >= 6 && header.bit_depth == 8 {
                        if r == transparency[1]
                            && g == transparency[3]
                            && b == transparency[5]
                        {
                            alpha = 0;
                        }
                    }
                    pack_rgb(r, g, b, alpha)
                }
                3 => {
                    let index = sample_bits(row, x, header.bit_depth) as usize;
                    let at = index.checked_mul(3).ok_or(ImageError::Malformed)?;
                    if at + 3 > palette.len() {
                        return Err(ImageError::Malformed);
                    }
                    let alpha = transparency.get(index).copied().unwrap_or(255);
                    pack_rgb(palette[at], palette[at + 1], palette[at + 2], alpha)
                }
                4 => {
                    let (gray, alpha) = if header.bit_depth == 16 {
                        (row[x * 4], row[x * 4 + 2])
                    } else {
                        (row[x * 2], row[x * 2 + 1])
                    };
                    pack_rgb(gray, gray, gray, alpha)
                }
                _ => {
                    let (r, g, b, a) = if header.bit_depth == 16 {
                        (
                            row[x * 8],
                            row[x * 8 + 2],
                            row[x * 8 + 4],
                            row[x * 8 + 6],
                        )
                    } else {
                        (
                            row[x * 4],
                            row[x * 4 + 1],
                            row[x * 4 + 2],
                            row[x * 4 + 3],
                        )
                    };
                    pack_rgb(r, g, b, a)
                }
            };
            pixels[y * width + x] = pixel;
        }
    }
    Ok(Image {
        width: header.width,
        height: header.height,
        pixels,
    })
}

fn sample_bits(row: &[u8], x: usize, bit_depth: u8) -> u32 {
    match bit_depth {
        8 => row[x] as u32,
        16 => u16::from_be_bytes([row[x * 2], row[x * 2 + 1]]) as u32,
        bits => {
            let bit = x * bits as usize;
            let byte = row[bit / 8];
            let shift = 8 - bits as usize - (bit % 8);
            ((byte >> shift) & ((1u8 << bits) - 1)) as u32
        }
    }
}

fn scale_sample(value: u32, bit_depth: u8) -> u8 {
    match bit_depth {
        1 => {
            if value != 0 {
                255
            } else {
                0
            }
        }
        2 => (value * 85) as u8,
        4 => (value * 17) as u8,
        8 => value as u8,
        16 => (value >> 8) as u8,
        _ => 0,
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let pa = (p - a as i32).abs();
    let pb = (p - b as i32).abs();
    let pc = (p - c as i32).abs();
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

// ---------------------------------------------------------------------------
// zlib / DEFLATE (RFC 1950 / RFC 1951)
// ---------------------------------------------------------------------------

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u32,
    bits: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        BitReader {
            data,
            pos: 0,
            buffer: 0,
            bits: 0,
        }
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, ImageError> {
        if count == 0 {
            return Ok(0);
        }
        while self.bits < count {
            if self.pos >= self.data.len() {
                return Err(ImageError::Truncated);
            }
            self.buffer |= (self.data[self.pos] as u32) << self.bits;
            self.pos += 1;
            self.bits += 8;
        }
        let mask = if count >= 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        };
        let value = self.buffer & mask;
        self.buffer >>= count;
        self.bits -= count;
        Ok(value)
    }

    fn align_byte(&mut self) {
        self.buffer = 0;
        self.bits = 0;
    }

    fn read_byte(&mut self) -> Result<u8, ImageError> {
        if self.pos >= self.data.len() {
            return Err(ImageError::Truncated);
        }
        let byte = self.data[self.pos];
        self.pos += 1;
        Ok(byte)
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, ImageError> {
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length > 15 {
                return Err(ImageError::BadZlib);
            }
            if length > 0 {
                counts[length as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for length in 1..=15 {
            offsets[length] = total;
            total = total
                .checked_add(counts[length])
                .ok_or(ImageError::BadZlib)?;
        }
        let mut symbols = vec![0u16; total as usize];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length > 0 {
                let slot = offsets[length as usize] as usize;
                if slot >= symbols.len() {
                    return Err(ImageError::BadZlib);
                }
                symbols[slot] = symbol as u16;
                offsets[length as usize] += 1;
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, ImageError> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for length in 1..=15 {
            code |= reader.read_bits(1)? as i32;
            let count = self.counts[length] as i32;
            if code - count < first {
                let slot = index + (code - first);
                if slot < 0 || slot as usize >= self.symbols.len() {
                    return Err(ImageError::BadZlib);
                }
                return Ok(self.symbols[slot as usize]);
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err(ImageError::BadZlib)
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn fixed_tables() -> Result<(Huffman, Huffman), ImageError> {
    let mut lit_lengths = [0u8; 288];
    for (index, length) in lit_lengths.iter_mut().enumerate() {
        *length = match index {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let dist_lengths = [5u8; 32];
    Ok((Huffman::new(&lit_lengths)?, Huffman::new(&dist_lengths)?))
}

fn dynamic_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman), ImageError> {
    let hlit = reader.read_bits(5)? as usize + 257;
    let hdist = reader.read_bits(5)? as usize + 1;
    let hclen = reader.read_bits(4)? as usize + 4;
    if hlit > 286 || hdist > 32 {
        return Err(ImageError::BadZlib);
    }
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut code_lengths = [0u8; 19];
    for i in 0..hclen {
        code_lengths[ORDER[i]] = reader.read_bits(3)? as u8;
    }
    let code_table = Huffman::new(&code_lengths)?;
    let total = hlit + hdist;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let symbol = code_table.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let Some(&previous) = lengths.last() else {
                    return Err(ImageError::BadZlib);
                };
                let repeat = reader.read_bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err(ImageError::BadZlib);
                }
                for _ in 0..repeat {
                    lengths.push(previous);
                }
            }
            17 => {
                let repeat = reader.read_bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err(ImageError::BadZlib);
                }
                for _ in 0..repeat {
                    lengths.push(0);
                }
            }
            18 => {
                let repeat = reader.read_bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return Err(ImageError::BadZlib);
                }
                for _ in 0..repeat {
                    lengths.push(0);
                }
            }
            _ => return Err(ImageError::BadZlib),
        }
    }
    let lit = Huffman::new(&lengths[..hlit])?;
    let dist = Huffman::new(&lengths[hlit..])?;
    Ok((lit, dist))
}

fn inflate_compressed(
    reader: &mut BitReader<'_>,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
    max_out: usize,
) -> Result<(), ImageError> {
    loop {
        let symbol = lit.decode(reader)?;
        match symbol {
            0..=255 => {
                if out.len() >= max_out {
                    return Err(ImageError::TooLarge);
                }
                out.push(symbol as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let index = (symbol - 257) as usize;
                let length = LENGTH_BASE[index] as usize
                    + reader.read_bits(LENGTH_EXTRA[index])? as usize;
                let dist_symbol = dist.decode(reader)? as usize;
                if dist_symbol >= DIST_BASE.len() {
                    return Err(ImageError::BadZlib);
                }
                let distance = DIST_BASE[dist_symbol] as usize
                    + reader.read_bits(DIST_EXTRA[dist_symbol])? as usize;
                if distance == 0 || distance > out.len() {
                    return Err(ImageError::BadZlib);
                }
                if out.len() + length > max_out {
                    return Err(ImageError::TooLarge);
                }
                for _ in 0..length {
                    let byte = out[out.len() - distance];
                    out.push(byte);
                }
            }
            _ => return Err(ImageError::BadZlib),
        }
    }
}

pub fn inflate_zlib(data: &[u8], max_out: usize) -> Result<Vec<u8>, ImageError> {
    if data.len() < 6 {
        return Err(ImageError::Truncated);
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0f != 8 || (cmf >> 4) > 7 || flg & 0x20 != 0 {
        return Err(ImageError::BadZlib);
    }
    if (((cmf as u16) << 8) | flg as u16) % 31 != 0 {
        return Err(ImageError::BadZlib);
    }
    let limit = max_out.min(MAX_INFLATE);
    let mut reader = BitReader::new(&data[2..]);
    let mut out = Vec::new();
    // Growing by doubling would pass the largest heap block.
    if limit > 4 << 20 { out.try_reserve_exact(limit).map_err(|_| ImageError::TooLarge)?; }
    loop {
        let final_block = reader.read_bits(1)? != 0;
        let block_type = reader.read_bits(2)?;
        match block_type {
            0 => {
                reader.align_byte();
                let len = reader.read_byte()? as u16 | ((reader.read_byte()? as u16) << 8);
                let nlen = reader.read_byte()? as u16 | ((reader.read_byte()? as u16) << 8);
                if len != !nlen {
                    return Err(ImageError::BadZlib);
                }
                if out.len() + len as usize > limit {
                    return Err(ImageError::TooLarge);
                }
                for _ in 0..len {
                    out.push(reader.read_byte()?);
                }
            }
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_compressed(&mut reader, &lit, &dist, &mut out, limit)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut reader)?;
                inflate_compressed(&mut reader, &lit, &dist, &mut out, limit)?;
            }
            _ => return Err(ImageError::BadZlib),
        }
        if final_block {
            break;
        }
    }
    reader.align_byte();
    let pos = reader.pos;
    let checksum = data
        .get(2 + pos..2 + pos + 4)
        .ok_or(ImageError::Truncated)?;
    let expected = u32::from_be_bytes([checksum[0], checksum[1], checksum[2], checksum[3]]);
    if adler32(&out) != expected {
        return Err(ImageError::BadZlib);
    }
    Ok(out)
}

/// Inflate a raw DEFLATE stream (RFC 1951), without a zlib or gzip wrapper.
pub fn inflate_raw(data: &[u8], max_out: usize) -> Result<Vec<u8>, ImageError> {
    if data.is_empty() {
        return Err(ImageError::Truncated);
    }
    let limit = max_out.min(MAX_INFLATE);
    let mut reader = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let final_block = reader.read_bits(1)? != 0;
        let block_type = reader.read_bits(2)?;
        match block_type {
            0 => {
                reader.align_byte();
                let len = reader.read_byte()? as usize | ((reader.read_byte()? as usize) << 8);
                let nlen = reader.read_byte()? as usize | ((reader.read_byte()? as usize) << 8);
                if len != (!nlen & 0xffff) {
                    return Err(ImageError::BadZlib);
                }
                if out.len() + len > limit {
                    return Err(ImageError::TooLarge);
                }
                for _ in 0..len {
                    out.push(reader.read_byte()?);
                }
            }
            1 => {
                let (lit, dist) = fixed_tables()?;
                inflate_compressed(&mut reader, &lit, &dist, &mut out, limit)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut reader)?;
                inflate_compressed(&mut reader, &lit, &dist, &mut out, limit)?;
            }
            _ => return Err(ImageError::BadZlib),
        }
        if final_block {
            break;
        }
    }
    Ok(out)
}
