//! GIF first-frame decoder for the native browser.
//!
//! Decodes GIF87a/GIF89a logical screens, global/local colour tables, the
//! graphic control extension transparency and the LZW image stream. Animation
//! frames after the first are ignored.

use super::{Image, ImageError, MAX_DIMENSION, MAX_PIXELS};
use alloc::vec;
use alloc::vec::Vec;

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn byte(&mut self) -> Result<u8, ImageError> {
        let value = *self.data.get(self.pos).ok_or(ImageError::Truncated)?;
        self.pos += 1;
        Ok(value)
    }

    fn u16(&mut self) -> Result<usize, ImageError> {
        let lo = self.byte()? as usize;
        let hi = self.byte()? as usize;
        Ok(lo | (hi << 8))
    }

    fn bytes(&mut self, count: usize) -> Result<&'a [u8], ImageError> {
        let end = self.pos.checked_add(count).ok_or(ImageError::TooLarge)?;
        let slice = self.data.get(self.pos..end).ok_or(ImageError::Truncated)?;
        self.pos = end;
        Ok(slice)
    }

    fn sub_blocks(&mut self) -> Result<Vec<u8>, ImageError> {
        let mut out = Vec::new();
        loop {
            let len = self.byte()? as usize;
            if len == 0 {
                return Ok(out);
            }
            if out.len() + len > 4 * 1024 * 1024 {
                return Err(ImageError::TooLarge);
            }
            out.extend_from_slice(self.bytes(len)?);
        }
    }
}

fn read_palette(reader: &mut Reader<'_>, count: usize) -> Result<Vec<u32>, ImageError> {
    let bytes = reader.bytes(count * 3)?;
    let mut palette = Vec::with_capacity(count);
    for index in 0..count {
        let r = bytes[index * 3];
        let g = bytes[index * 3 + 1];
        let b = bytes[index * 3 + 2];
        palette.push(0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32);
    }
    Ok(palette)
}

fn lzw_decode(min_code_size: u8, data: &[u8], expected: usize) -> Result<Vec<u8>, ImageError> {
    if !(2..=8).contains(&min_code_size) {
        return Err(ImageError::Malformed);
    }
    let min = min_code_size as usize;
    let clear = 1usize << min;
    let end = clear + 1;
    let mut prefix = [0u16; 4096];
    let mut suffix = [0u8; 4096];
    let mut first_char = [0u8; 4096];
    for index in 0..256 {
        suffix[index] = index as u8;
        first_char[index] = index as u8;
    }
    let mut next = end + 1;
    let mut code_size = min + 1;
    let mut out = Vec::with_capacity(expected.min(1 << 20));
    let mut bit_pos = 0usize;
    let total_bits = data.len() * 8;
    let mut previous: Option<usize> = None;
    let mut stack = Vec::with_capacity(4096);
    while out.len() < expected {
        if bit_pos + code_size > total_bits {
            return Err(ImageError::Truncated);
        }
        let mut code = 0usize;
        for bit in 0..code_size {
            let at = bit_pos + bit;
            let byte = data[at / 8];
            if byte & (1 << (at % 8)) != 0 {
                code |= 1 << bit;
            }
        }
        bit_pos += code_size;
        if code == clear {
            next = end + 1;
            code_size = min + 1;
            previous = None;
            continue;
        }
        if code == end {
            break;
        }
        stack.clear();
        let mut current = code;
        if current >= next {
            let Some(prev) = previous else {
                return Err(ImageError::Malformed);
            };
            if current > next {
                return Err(ImageError::Malformed);
            }
            stack.push(first_char[prev]);
            current = prev;
        } else if current >= clear && current < next {
            if prefix[current] as usize >= current {
                return Err(ImageError::Malformed);
            }
        }
        let mut guard = 0usize;
        loop {
            if current < clear {
                stack.push(current as u8);
                break;
            }
            if current >= 4096 || guard > 4096 {
                return Err(ImageError::Malformed);
            }
            stack.push(suffix[current]);
            current = prefix[current] as usize;
            guard += 1;
        }
        let first = *stack.last().ok_or(ImageError::Malformed)?;
        while let Some(byte) = stack.pop() {
            if out.len() >= expected {
                return Err(ImageError::Malformed);
            }
            out.push(byte);
        }
        if let Some(prev) = previous {
            if next < 4096 {
                prefix[next] = prev as u16;
                suffix[next] = first;
                first_char[next] = first_char[prev];
                next += 1;
                if next == (1 << code_size) && code_size < 12 {
                    code_size += 1;
                }
            }
        }
        previous = Some(code);
    }
    Ok(out)
}

pub fn decode_gif(data: &[u8]) -> Result<Image, ImageError> {
    if data.len() < 13 || (&data[..6] != b"GIF87a" && &data[..6] != b"GIF89a") {
        return Err(ImageError::Malformed);
    }
    let mut reader = Reader { data, pos: 6 };
    let screen_w = reader.u16()?;
    let screen_h = reader.u16()?;
    let packed = reader.byte()?;
    let _background = reader.byte()?;
    let _aspect = reader.byte()?;
    if screen_w == 0 || screen_h == 0 {
        return Err(ImageError::Malformed);
    }
    if screen_w > MAX_DIMENSION as usize || screen_h > MAX_DIMENSION as usize {
        return Err(ImageError::TooLarge);
    }
    if screen_w.saturating_mul(screen_h) > MAX_PIXELS {
        return Err(ImageError::TooLarge);
    }
    let global = if packed & 0x80 != 0 {
        let count = 2usize << (packed & 0x07);
        Some(read_palette(&mut reader, count)?)
    } else {
        None
    };
    let mut transparent: Option<u8> = None;
    loop {
        let block = reader.byte()?;
        match block {
            0x21 => {
                let label = reader.byte()?;
                if label == 0xf9 {
                    let _len = reader.byte()?;
                    let flags = reader.byte()?;
                    let index = reader.byte()?;
                    let _delay = reader.u16()?;
                    let _term = reader.byte()?;
                    transparent = if flags & 0x01 != 0 { Some(index) } else { None };
                } else {
                    let _ = reader.sub_blocks()?;
                }
            }
            0x2c => {
                let left = reader.u16()?;
                let top = reader.u16()?;
                let width = reader.u16()?;
                let height = reader.u16()?;
                let packed = reader.byte()?;
                if width == 0 || height == 0 || left + width > MAX_DIMENSION as usize || top + height > MAX_DIMENSION as usize {
                    return Err(ImageError::TooLarge);
                }
                if width.saturating_mul(height) > MAX_PIXELS || screen_w.saturating_mul(screen_h) > MAX_PIXELS {
                    return Err(ImageError::TooLarge);
                }
                let local = if packed & 0x80 != 0 {
                    let count = 2usize << (packed & 0x07);
                    Some(read_palette(&mut reader, count)?)
                } else {
                    None
                };
                let interlace = packed & 0x40 != 0;
                let palette = local
                    .as_ref()
                    .or(global.as_ref())
                    .ok_or(ImageError::Malformed)?;
                let min_code = reader.byte()?;
                let stream = reader.sub_blocks()?;
                let pixels = lzw_decode(min_code, &stream, width * height)?;
                let mut image = Image {
                    width: screen_w as u32,
                    height: screen_h as u32,
                    pixels: vec![self_background(&global).unwrap_or(0x0000_0000); screen_w * screen_h],
                };
                let mut rows: Vec<usize> = Vec::with_capacity(height);
                if interlace {
                    for &(start, step) in &[(0usize, 8usize), (4, 8), (2, 4), (1, 2)] {
                        let mut y = start;
                        while y < height {
                            rows.push(y);
                            y += step;
                        }
                    }
                } else {
                    rows.extend(0..height);
                }
                for (row_index, &y) in rows.iter().enumerate() {
                    if row_index >= height {
                        break;
                    }
                    for x in 0..width {
                        let color_index = pixels[row_index * width + x] as usize;
                        let mut color = *palette.get(color_index).ok_or(ImageError::Malformed)?;
                        if transparent == Some(color_index as u8) {
                            color = 0x0000_0000;
                        }
                        let dx = left + x;
                        let dy = top + y;
                        if dx < screen_w && dy < screen_h {
                            image.pixels[dy * screen_w + dx] = color;
                        }
                    }
                }
                return Ok(image);
            }
            0x3b => return Err(ImageError::Malformed),
            _ => return Err(ImageError::Malformed),
        }
    }
}

fn self_background(global: &Option<Vec<u32>>) -> Option<u32> {
    global.as_ref().and_then(|palette| palette.first().copied())
}
