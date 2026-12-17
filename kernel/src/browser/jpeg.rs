//! Baseline JPEG decoder for the native browser.
//!
//! Supports 8-bit grayscale and YCbCr with 4:4:4, 4:2:2 and 4:2:0 sampling,
//! restart markers and all common Huffman/quantisation tables. Progressive
//! JPEG is refused cleanly with [`ImageError::Unsupported`].

use super::{Image, ImageError, MAX_DIMENSION, MAX_PIXELS};
use alloc::vec;
use alloc::vec::Vec;

const ZZ: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41,
    34, 27, 20, 13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23,
    30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const COS: [[f32; 8]; 8] = [
    [0.707107, 0.707107, 0.707107, 0.707107, 0.707107, 0.707107, 0.707107, 0.707107],
    [0.980785, 0.831470, 0.555570, 0.195090, -0.195090, -0.555570, -0.831470, -0.980785],
    [0.923880, 0.382683, -0.382683, -0.923880, -0.923880, -0.382683, 0.382683, 0.923880],
    [0.831470, -0.195090, -0.980785, -0.555570, 0.555570, 0.980785, 0.195090, -0.831470],
    [0.707107, -0.707107, -0.707107, 0.707107, 0.707107, -0.707107, -0.707107, 0.707107],
    [0.555570, -0.980785, 0.195090, 0.831470, -0.831470, -0.195090, 0.980785, -0.555570],
    [0.382683, -0.923880, 0.923880, -0.382683, -0.382683, 0.923880, -0.923880, 0.382683],
    [0.195090, -0.555570, 0.831470, -0.980785, 0.980785, -0.831470, 0.555570, -0.195090],
];

struct Component {
    id: u8,
    h: usize,
    v: usize,
    tq: usize,
    dc_table: usize,
    ac_table: usize,
    dc_pred: i32,
    stride: usize,
    height: usize,
    plane: Vec<u8>,
}

#[derive(Clone)]
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u8>,
}

impl Huffman {
    fn new(counts: [u16; 16], symbols: Vec<u8>) -> Result<Self, ImageError> {
        let total: usize = counts.iter().map(|c| *c as usize).sum();
        if total == 0 || total > 256 || symbols.len() != total {
            return Err(ImageError::Malformed);
        }
        // Reject oversubscribed code lengths.
        let mut left = 1i32;
        for count in counts {
            left = (left << 1) - count as i32;
            if left < 0 {
                return Err(ImageError::Malformed);
            }
        }
        Ok(Huffman { counts, symbols })
    }

    fn decode(&self, bits: &mut BitReader<'_>) -> Result<u8, ImageError> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 0..16 {
            code = (code << 1) | bits.read_bit()? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                let slot = index + (code - first);
                if slot < 0 || slot as usize >= self.symbols.len() {
                    return Err(ImageError::Malformed);
                }
                return Ok(self.symbols[slot as usize]);
            }
            index += count;
            first = (first + count) << 1;
        }
        Err(ImageError::Malformed)
    }
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    buffer: u8,
    left: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8], pos: usize) -> Self {
        BitReader {
            data,
            pos,
            buffer: 0,
            left: 0,
        }
    }

    fn next_byte(&mut self) -> Result<u8, ImageError> {
        let byte = *self.data.get(self.pos).ok_or(ImageError::Truncated)?;
        self.pos += 1;
        if byte != 0xff {
            return Ok(byte);
        }
        loop {
            let next = *self.data.get(self.pos).ok_or(ImageError::Truncated)?;
            self.pos += 1;
            if next == 0xff {
                continue;
            }
            if next == 0 {
                return Ok(0xff);
            }
            return Err(ImageError::Malformed);
        }
    }

    fn read_bit(&mut self) -> Result<u8, ImageError> {
        if self.left == 0 {
            self.buffer = self.next_byte()?;
            self.left = 8;
        }
        self.left -= 1;
        Ok((self.buffer >> self.left) & 1)
    }

    fn read_bits(&mut self, count: u8) -> Result<u32, ImageError> {
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.read_bit()? as u32;
        }
        Ok(value)
    }

    fn receive_extend(&mut self, count: u8) -> Result<i32, ImageError> {
        if count == 0 {
            return Ok(0);
        }
        if count > 16 {
            return Err(ImageError::Malformed);
        }
        let value = self.read_bits(count)? as i32;
        let threshold = 1 << (count - 1);
        if value < threshold {
            Ok(value - ((1 << count) - 1))
        } else {
            Ok(value)
        }
    }

    fn align(&mut self) {
        self.left = 0;
    }

    fn restart(&mut self) -> Result<(), ImageError> {
        self.align();
        let mut saw_ff = false;
        while let Some(&byte) = self.data.get(self.pos) {
            if !saw_ff {
                if byte != 0xff {
                    return Err(ImageError::Malformed);
                }
                saw_ff = true;
                self.pos += 1;
                continue;
            }
            self.pos += 1;
            if byte == 0xff {
                continue;
            }
            if (0xd0..=0xd7).contains(&byte) {
                return Ok(());
            }
            return Err(ImageError::Malformed);
        }
        Err(ImageError::Truncated)
    }
}

fn read_u16(data: &[u8], pos: &mut usize) -> Result<usize, ImageError> {
    let hi = *data.get(*pos).ok_or(ImageError::Truncated)? as usize;
    let lo = *data.get(*pos + 1).ok_or(ImageError::Truncated)? as usize;
    *pos += 2;
    Ok((hi << 8) | lo)
}

fn idct_block(block: &[i32; 64], out: &mut [u8; 64]) {
    let mut tmp = [0f32; 64];
    for v in 0..8 {
        for x in 0..8 {
            let mut sum = 0f32;
            for u in 0..8 {
                sum += block[v * 8 + u] as f32 * COS[u][x];
            }
            tmp[v * 8 + x] = sum;
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0f32;
            for v in 0..8 {
                sum += tmp[v * 8 + x] * COS[v][y];
            }
            let value = (sum * 0.25 + 128.5).clamp(0.0, 255.0) as u8;
            out[y * 8 + x] = value;
        }
    }
}

fn decode_block(
    bits: &mut BitReader<'_>,
    dc: &Huffman,
    ac: &Huffman,
    quant: &[u16; 64],
    predictor: &mut i32,
) -> Result<[i32; 64], ImageError> {
    let mut coefficients = [0i32; 64];
    let dc_size = dc.decode(bits)? as u8;
    if dc_size > 11 {
        return Err(ImageError::Malformed);
    }
    let diff = bits.receive_extend(dc_size)?;
    *predictor += diff;
    coefficients[0] = *predictor * quant[0] as i32;
    let mut k = 1usize;
    while k < 64 {
        let symbol = ac.decode(bits)?;
        if symbol == 0 {
            break;
        }
        if symbol == 0xf0 {
            k += 16;
            continue;
        }
        let run = (symbol >> 4) as usize;
        let size = (symbol & 0x0f) as u8;
        if size > 10 {
            return Err(ImageError::Malformed);
        }
        k += run;
        if k >= 64 {
            return Err(ImageError::Malformed);
        }
        let value = bits.receive_extend(size)?;
        let natural = ZZ[k];
        coefficients[natural] = value * quant[k] as i32;
        k += 1;
    }
    Ok(coefficients)
}

struct Decoder {
    width: usize,
    height: usize,
    components: Vec<Component>,
    quant: [[u16; 64]; 4],
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    restart_interval: usize,
    hmax: usize,
    vmax: usize,
    mcu_w: usize,
    mcu_h: usize,
}

fn new_decoder(data: &[u8]) -> Result<Decoder, ImageError> {
    let mut pos = 2usize;
    loop {
        if pos >= data.len() {
            return Err(ImageError::Truncated);
        }
        if data[pos] != 0xff {
            pos += 1;
            continue;
        }
        while pos < data.len() && data[pos] == 0xff {
            pos += 1;
        }
        let marker = *data.get(pos).ok_or(ImageError::Truncated)?;
        pos += 1;
        match marker {
            0xd8 | 0x01 | 0xd0..=0xd7 => continue,
            0xd9 => return Err(ImageError::Malformed),
            0xc0 | 0xc1 => {
                let len = read_u16(data, &mut pos)?;
                if len < 8 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                let precision = data[pos];
                if precision != 8 {
                    return Err(ImageError::Unsupported);
                }
                let height = ((data[pos + 1] as usize) << 8) | data[pos + 2] as usize;
                let width = ((data[pos + 3] as usize) << 8) | data[pos + 4] as usize;
                let count = data[pos + 5] as usize;
                if width == 0 || height == 0 {
                    return Err(ImageError::Malformed);
                }
                if width > MAX_DIMENSION as usize || height > MAX_DIMENSION as usize {
                    return Err(ImageError::TooLarge);
                }
                if width.saturating_mul(height) > MAX_PIXELS {
                    return Err(ImageError::TooLarge);
                }
                if !matches!(count, 1 | 3) || pos + 6 + count * 3 != end {
                    return Err(if matches!(count, 1 | 3) { ImageError::Malformed } else { ImageError::Unsupported });
                }
                let mut components = Vec::with_capacity(count);
                let mut hmax = 1usize;
                let mut vmax = 1usize;
                for index in 0..count {
                    let base = pos + 6 + index * 3;
                    let id = data[base];
                    let sampling = data[base + 1];
                    let h = (sampling >> 4) as usize;
                    let v = (sampling & 0x0f) as usize;
                    let tq = data[base + 2] as usize;
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || tq >= 4 {
                        return Err(ImageError::Malformed);
                    }
                    hmax = hmax.max(h);
                    vmax = vmax.max(v);
                    components.push(Component {
                        id,
                        h,
                        v,
                        tq,
                        dc_table: 0,
                        ac_table: 0,
                        dc_pred: 0,
                        stride: 0,
                        height: 0,
                        plane: Vec::new(),
                    });
                }
                if components.iter().any(|c| hmax % c.h != 0) || components.iter().any(|c| vmax % c.v != 0) {
                    return Err(ImageError::Malformed);
                }
                let mcu_w = (width + 8 * hmax - 1) / (8 * hmax);
                let mcu_h = (height + 8 * vmax - 1) / (8 * vmax);
                for component in &mut components {
                    component.stride = mcu_w * component.h * 8;
                    component.height = mcu_h * component.v * 8;
                    component.plane = vec![0u8; component.stride * component.height];
                }
                return Ok(Decoder {
                    width,
                    height,
                    components,
                    quant: [[0; 64]; 4],
                    dc: [None, None, None, None],
                    ac: [None, None, None, None],
                    restart_interval: 0,
                    hmax,
                    vmax,
                    mcu_w,
                    mcu_h,
                });
            }
            0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf => {
                return Err(ImageError::Unsupported);
            }
            0xda => return Err(ImageError::Malformed),
            _ => {
                let len = read_u16(data, &mut pos)?;
                if len < 2 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                pos = end;
            }
        }
    }
}

pub fn decode_jpeg(data: &[u8]) -> Result<Image, ImageError> {
    if data.len() < 4 || data[0] != 0xff || data[1] != 0xd8 {
        return Err(ImageError::Malformed);
    }
    let mut pos = 2usize;
    let mut decoder: Option<Decoder> = Some(new_decoder(data)?);
    loop {
        if pos >= data.len() {
            return Err(ImageError::Truncated);
        }
        if data[pos] != 0xff {
            return Err(ImageError::Malformed);
        }
        while pos < data.len() && data[pos] == 0xff {
            pos += 1;
        }
        let marker = *data.get(pos).ok_or(ImageError::Truncated)?;
        pos += 1;
        match marker {
            0xd8 => continue,
            0xd9 => return Err(ImageError::Malformed),
            0xc0 | 0xc1 => {
                let len = read_u16(data, &mut pos)?;
                if len < 2 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                pos = end;
            }
            0xc2 | 0xc3 | 0xc5 | 0xc6 | 0xc7 | 0xc9 | 0xca | 0xcb | 0xcd | 0xce | 0xcf => {
                return Err(ImageError::Unsupported);
            }
            0xc4 => {
                let len = read_u16(data, &mut pos)?;
                if len < 4 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                let Some(decoder) = decoder.as_mut() else {
                    return Err(ImageError::Malformed);
                };
                while pos < end {
                    let info = data[pos];
                    pos += 1;
                    let class = (info >> 4) as usize;
                    let id = (info & 0x0f) as usize;
                    if class > 1 || id >= 4 || pos + 16 > end {
                        return Err(ImageError::Malformed);
                    }
                    let mut counts = [0u16; 16];
                    let mut total = 0usize;
                    for slot in &mut counts {
                        *slot = data[pos] as u16;
                        total += *slot as usize;
                        pos += 1;
                    }
                    if total == 0 || total > 256 || pos + total > end {
                        return Err(ImageError::Malformed);
                    }
                    let symbols = data[pos..pos + total].to_vec();
                    pos += total;
                    let table = Huffman::new(counts, symbols)?;
                    if class == 0 {
                        decoder.dc[id] = Some(table);
                    } else {
                        decoder.ac[id] = Some(table);
                    }
                }
                if pos != end {
                    return Err(ImageError::Malformed);
                }
            }
            0xdb => {
                let len = read_u16(data, &mut pos)?;
                if len < 3 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                let Some(decoder) = decoder.as_mut() else {
                    return Err(ImageError::Malformed);
                };
                while pos < end {
                    let info = data[pos];
                    pos += 1;
                    let precision = info >> 4;
                    let id = (info & 0x0f) as usize;
                    if precision > 1 || id >= 4 {
                        return Err(ImageError::Malformed);
                    }
                    let bytes = if precision == 0 { 64 } else { 128 };
                    if pos + bytes > end {
                        return Err(ImageError::Malformed);
                    }
                    for slot in &mut decoder.quant[id] {
                        *slot = if precision == 0 {
                            let value = data[pos] as u16;
                            pos += 1;
                            value
                        } else {
                            let value = ((data[pos] as u16) << 8) | data[pos + 1] as u16;
                            pos += 2;
                            value
                        };
                    }
                }
                if pos != end {
                    return Err(ImageError::Malformed);
                }
            }
            0xdd => {
                let len = read_u16(data, &mut pos)?;
                if len != 4 {
                    return Err(ImageError::Malformed);
                }
                let interval = read_u16(data, &mut pos)?;
                if let Some(decoder) = decoder.as_mut() {
                    decoder.restart_interval = interval;
                }
            }
            0xda => {
                let len = read_u16(data, &mut pos)?;
                if len < 6 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                let mut decoder = decoder.take().ok_or(ImageError::Malformed)?;
                let count = data[pos] as usize;
                if count == 0 || count > decoder.components.len() || pos + 4 + count * 2 != end {
                    return Err(ImageError::Malformed);
                }
                let mut scan: Vec<usize> = Vec::with_capacity(count);
                for index in 0..count {
                    let id = data[pos + 1 + index * 2];
                    let tables = data[pos + 2 + index * 2];
                    let Some(comp) = decoder.components.iter().position(|c| c.id == id) else {
                        return Err(ImageError::Malformed);
                    };
                    if scan.contains(&comp) {
                        return Err(ImageError::Malformed);
                    }
                    let dc_id = (tables >> 4) as usize;
                    let ac_id = (tables & 0x0f) as usize;
                    if dc_id >= 4 || ac_id >= 4 {
                        return Err(ImageError::Malformed);
                    }
                    decoder.components[comp].dc_table = dc_id;
                    decoder.components[comp].ac_table = ac_id;
                    scan.push(comp);
                }
                let ss = data[pos + 1 + count * 2];
                let se = data[pos + 2 + count * 2];
                let ahal = data[pos + 3 + count * 2];
                if ss != 0 || se != 63 || ahal != 0 {
                    return Err(ImageError::Unsupported);
                }
                let scan_data = &data[end..];
                decode_scan(&mut decoder, &scan, scan_data)?;
                return build_image(&decoder);
            }
            0x01 | 0xd0..=0xd7 => {}
            _ => {
                let len = read_u16(data, &mut pos)?;
                if len < 2 {
                    return Err(ImageError::Malformed);
                }
                let end = pos + len - 2;
                if end > data.len() {
                    return Err(ImageError::Truncated);
                }
                pos = end;
            }
        }
    }
}

fn decode_scan(decoder: &mut Decoder, scan: &[usize], scan_data: &[u8]) -> Result<(), ImageError> {
    let mut bits = BitReader::new(scan_data, 0);
    let mut predictors = [0i32; 4];
    let total_mcus = if scan.len() == 1 {
        let comp = &decoder.components[scan[0]];
        let comp_w = (decoder.width * comp.h + decoder.hmax - 1) / decoder.hmax;
        let comp_h = (decoder.height * comp.v + decoder.vmax - 1) / decoder.vmax;
        ((comp_w + 7) / 8).max(1) * ((comp_h + 7) / 8).max(1)
    } else {
        decoder.mcu_w * decoder.mcu_h
    };
    let interval = decoder.restart_interval;
    let mut decoded = 0usize;
    for mcu in 0..total_mcus {
        if scan.len() == 1 {
            let ci = scan[0];
            let (blocks_w, blocks_h) = {
                let comp = &decoder.components[ci];
                let comp_w = (decoder.width * comp.h + decoder.hmax - 1) / decoder.hmax;
                let comp_h = (decoder.height * comp.v + decoder.vmax - 1) / decoder.vmax;
                (((comp_w + 7) / 8).max(1), ((comp_h + 7) / 8).max(1))
            };
            let bx = mcu % blocks_w;
            let by = mcu / blocks_w;
            if by >= blocks_h {
                break;
            }
            decode_one_block(decoder, &mut bits, &mut predictors, ci, bx, by)?;
        } else {
            let mx = mcu % decoder.mcu_w;
            let my = mcu / decoder.mcu_w;
            for &ci in scan {
                let comp_h = decoder.components[ci].h;
                let comp_v = decoder.components[ci].v;
                for v in 0..comp_v {
                    for h in 0..comp_h {
                        let bx = mx * comp_h + h;
                        let by = my * comp_v + v;
                        decode_one_block(decoder, &mut bits, &mut predictors, ci, bx, by)?;
                    }
                }
            }
        }
        decoded += 1;
        if interval > 0 && decoded % interval == 0 && decoded < total_mcus {
            bits.restart()?;
            for pred in &mut predictors {
                *pred = 0;
            }
        }
    }
    let _ = predictors;
    Ok(())
}

fn decode_one_block(
    decoder: &mut Decoder,
    bits: &mut BitReader<'_>,
    predictors: &mut [i32; 4],
    ci: usize,
    bx: usize,
    by: usize,
) -> Result<(), ImageError> {
    let tq = decoder.components[ci].tq;
    if tq >= 4 {
        return Err(ImageError::Malformed);
    }
    let dc_id = decoder.components[ci].dc_table;
    let ac_id = decoder.components[ci].ac_table;
    let dc = decoder.dc[dc_id].clone().ok_or(ImageError::Malformed)?;
    let ac = decoder.ac[ac_id].clone().ok_or(ImageError::Malformed)?;
    let quant = decoder.quant[tq];
    let coeffs = decode_block(bits, &dc, &ac, &quant, &mut predictors[ci])?;
    let mut pixels = [0u8; 64];
    idct_block(&coeffs, &mut pixels);
    let comp = &mut decoder.components[ci];
    let x0 = bx * 8;
    let y0 = by * 8;
    if x0 + 8 <= comp.stride && y0 + 8 <= comp.height {
        for y in 0..8 {
            let row = (y0 + y) * comp.stride + x0;
            comp.plane[row..row + 8].copy_from_slice(&pixels[y * 8..(y + 1) * 8]);
        }
    }
    comp.dc_pred = predictors[ci];
    Ok(())
}

fn build_image(decoder: &Decoder) -> Result<Image, ImageError> {
    let width = decoder.width;
    let height = decoder.height;
    let mut pixels = vec![0u32; width * height];
    if decoder.components.len() == 1 {
        let comp = &decoder.components[0];
        for y in 0..height {
            let sy = (y * comp.v / decoder.vmax).min(comp.height.saturating_sub(1));
            for x in 0..width {
                let sx = (x * comp.h / decoder.hmax).min(comp.stride.saturating_sub(1));
                let sample = *comp.plane.get(sy * comp.stride + sx).unwrap_or(&0) as u32;
                pixels[y * width + x] = 0xff00_0000 | (sample << 16) | (sample << 8) | sample;
            }
        }
    } else {
        for y in 0..height {
            for x in 0..width {
                let mut sample = [0i32; 3];
                for (index, comp) in decoder.components.iter().enumerate().take(3) {
                    let sx = (x * comp.h / decoder.hmax).min(comp.stride.saturating_sub(1));
                    let sy = (y * comp.v / decoder.vmax).min(comp.height.saturating_sub(1));
                    sample[index] = *comp.plane.get(sy * comp.stride + sx).unwrap_or(&0) as i32;
                }
                let luma = sample[0] as f32;
                let cb = sample[1] as f32 - 128.0;
                let cr = sample[2] as f32 - 128.0;
                let r = (luma + 1.402 * cr).clamp(0.0, 255.0) as u8;
                let g = (luma - 0.344136 * cb - 0.714136 * cr).clamp(0.0, 255.0) as u8;
                let b = (luma + 1.772 * cb).clamp(0.0, 255.0) as u8;
                pixels[y * width + x] = 0xff00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32;
            }
        }
    }
    Ok(Image {
        width: width as u32,
        height: height as u32,
        pixels,
    })
}
