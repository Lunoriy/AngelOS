//! CAVLC residual syntax decoding.

use super::bitreader::BitReader;
use super::tables::{
    CHROMA_DC_COEFF_TOKEN_BITS, CHROMA_DC_COEFF_TOKEN_LEN, CHROMA_DC_TOTAL_ZEROS_BITS,
    CHROMA_DC_TOTAL_ZEROS_LEN, COEFF_TOKEN_BITS, COEFF_TOKEN_LEN, RUN_BITS, RUN_LEN,
    TOTAL_ZEROS_BITS, TOTAL_ZEROS_LEN,
};

pub fn decode_vlc(r: &mut BitReader, lens: &[i32], bits: &[i32]) -> Result<usize, &'static str> {
    let peek = r.peek_bits(16);
    for (idx, (&len, &code)) in lens.iter().zip(bits.iter()).enumerate() {
        if len > 0 && len <= 16 {
            let l = len as u32;
            let suffix = peek >> (16 - l);
            if suffix == (code as u32) {
                r.skip_bits(l as usize);
                if r.overrun() {
                    return Err("bitstream overrun");
                }
                return Ok(idx);
            }
        }
    }
    Err("invalid VLC code")
}

fn read_level_prefix(r: &mut BitReader) -> Result<u32, &'static str> {
    let mut zeros = 0u32;
    loop {
        let bit = r.read_bit();
        if r.overrun() {
            return Err("bitstream overrun");
        }
        if bit == 1 {
            return Ok(zeros);
        }
        zeros += 1;
        if zeros > 28 {
            return Err("level prefix too large");
        }
    }
}

fn map_level(code: i64) -> i32 {
    if code & 1 == 0 {
        ((code + 2) >> 1) as i32
    } else {
        -(((code + 1) >> 1) as i32)
    }
}

fn decode_first_level(r: &mut BitReader, initial_suffix: u32, trailing_ones: u32) -> Result<(i32, u32), &'static str> {
    let prefix = read_level_prefix(r)?;
    let mut code: i64;
    if prefix < 14 {
        if initial_suffix > 0 {
            code = ((prefix as i64) << 1) | r.read_bit() as i64;
        } else {
            code = prefix as i64;
        }
    } else if prefix == 14 {
        if initial_suffix > 0 {
            code = ((14i64) << 1) | r.read_bit() as i64;
        } else {
            code = 14 + r.read_bits(4) as i64;
        }
    } else {
        if prefix > 28 {
            return Err("invalid level prefix");
        }
        code = 30;
        if prefix >= 16 {
            code += (1i64 << (prefix - 3)) - 4096;
        }
        code += r.read_bits(prefix - 3) as i64;
    }
    if r.overrun() {
        return Err("bitstream overrun");
    }
    if trailing_ones < 3 {
        code += 2;
    }
    let level = map_level(code);
    let abs = level.abs();
    let suffix = if abs > 3 { 2 } else { 1 };
    Ok((level, suffix))
}

fn decode_other_level(r: &mut BitReader, suffix_len: &mut u32) -> Result<i32, &'static str> {
    const LIMIT: [i32; 7] = [0, 3, 6, 12, 24, 48, i32::MAX];
    let sl = (*suffix_len).min(6);
    let prefix = read_level_prefix(r)?;
    let mut code: i64;
    if prefix < 15 {
        let suffix_bits = r.read_bits(sl) as i64;
        code = ((prefix as i64) << sl) + suffix_bits;
    } else {
        if prefix > 28 {
            return Err("invalid level prefix");
        }
        code = 15i64 << sl;
        if prefix >= 16 {
            code += (1i64 << (prefix - 3)) - 4096;
        }
        code += r.read_bits(prefix - 3) as i64;
    }
    if r.overrun() {
        return Err("bitstream overrun");
    }
    let level = map_level(code);
    if level.abs() > LIMIT[sl as usize] {
        *suffix_len = sl + 1;
    }
    Ok(level)
}

fn decode_run_before(r: &mut BitReader, zeros_left: u32) -> Result<u32, &'static str> {
    let row = if zeros_left < 7 { (zeros_left - 1) as usize } else { 6 };
    let idx = decode_vlc(r, &RUN_LEN[row], &RUN_BITS[row])?;
    Ok(idx as u32)
}

/// Decode one CAVLC residual block.
///
/// `scan` gives the output positions for each coefficient scan index.
/// `qmul` is the dequantization table indexed by output raster position; `None`
/// stores raw levels (used by luma/chroma DC transforms).
pub fn decode_residual(
    r: &mut BitReader,
    max_coeff: u32,
    n_c: u32,
    chroma_dc: bool,
    scan: &[usize],
    qmul: Option<&[i32; 16]>,
    out: &mut [i32],
) -> Result<u32, &'static str> {
    let (total_coeff, trailing_ones) = if chroma_dc {
        let idx = decode_vlc(r, &CHROMA_DC_COEFF_TOKEN_LEN, &CHROMA_DC_COEFF_TOKEN_BITS)?;
        ((idx >> 2) as u32, (idx & 3) as u32)
    } else {
        let table = match n_c {
            0 | 1 => 0,
            2 | 3 => 1,
            4..=7 => 2,
            _ => 3,
        };
        let idx = decode_vlc(r, &COEFF_TOKEN_LEN[table], &COEFF_TOKEN_BITS[table])?;
        ((idx >> 2) as u32, (idx & 3) as u32)
    };
    if total_coeff == 0 {
        return Ok(0);
    }
    if total_coeff > max_coeff {
        return Err("total_coeff exceeds max_coeff");
    }
    if trailing_ones > total_coeff || trailing_ones > 3 {
        return Err("invalid trailing ones");
    }
    let mut levels = [0i32; 16];
    for k in 0..trailing_ones as usize {
        let sign = r.read_bit();
        if r.overrun() {
            return Err("bitstream overrun");
        }
        levels[k] = if sign == 0 { 1 } else { -1 };
    }
    if trailing_ones < total_coeff {
        let initial_suffix = if total_coeff > 10 && trailing_ones < 3 { 1 } else { 0 };
        let (lev, mut suffix) = decode_first_level(r, initial_suffix, trailing_ones)?;
        levels[trailing_ones as usize] = lev;
        for i in (trailing_ones as usize + 1)..total_coeff as usize {
            levels[i] = decode_other_level(r, &mut suffix)?;
        }
    }
    let mut zeros_left: i32 = if total_coeff == max_coeff {
        0
    } else if chroma_dc {
        let row = (total_coeff - 1) as usize;
        decode_vlc(r, &CHROMA_DC_TOTAL_ZEROS_LEN[row], &CHROMA_DC_TOTAL_ZEROS_BITS[row])? as i32
    } else {
        let row = (total_coeff - 1) as usize;
        decode_vlc(r, &TOTAL_ZEROS_LEN[row], &TOTAL_ZEROS_BITS[row])? as i32
    };
    if zeros_left < 0 || zeros_left as u32 + total_coeff > max_coeff {
        return Err("invalid total_zeros");
    }
    let mut scan_idx: i32 = zeros_left + total_coeff as i32 - 1;
    for i in 0..total_coeff as usize {
        if i > 0 {
            if zeros_left > 0 {
                let run = decode_run_before(r, zeros_left as u32)? as i32;
                zeros_left -= run;
                if zeros_left < 0 {
                    return Err("negative zeros_left");
                }
                scan_idx -= 1 + run;
            } else {
                scan_idx -= 1;
            }
        }
        if scan_idx < 0 || scan_idx as usize >= scan.len() {
            return Err("invalid coefficient scan index");
        }
        let pos = scan[scan_idx as usize];
        if pos >= out.len() {
            return Err("coefficient position out of range");
        }
        let value = match qmul {
            Some(qm) => {
                let q = qm.get(pos).copied().unwrap_or(0);
                (((levels[i] as i64) * (q as i64) + 32) >> 6) as i32
            }
            None => levels[i],
        };
        out[pos] = value;
    }
    Ok(total_coeff)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::bitreader::BitReader;
    use super::super::tables::ZIGZAG;

    fn pack(bits: &str) -> alloc::vec::Vec<u8> {
        let bits: alloc::string::String = bits.chars().filter(|c| *c == '0' || *c == '1').collect();
        let mut out = alloc::vec::Vec::new();
        let mut cur = 0u8;
        let mut n = 0u32;
        for ch in bits.bytes() {
            cur = (cur << 1) | (ch - b'0');
            n += 1;
            if n == 8 {
                out.push(cur);
                cur = 0;
                n = 0;
            }
        }
        if n != 0 {
            out.push(cur << (8 - n));
        }
        out
    }

    #[test]
    fn residual_single_trailing_one_raw_and_dequant() {
        let data = pack("0101");
        let mut r = BitReader::new(&data);
        let mut out = [0i32; 16];
        let total = decode_residual(&mut r, 16, 0, false, &ZIGZAG, None, &mut out).unwrap();
        assert_eq!(total, 1);
        assert_eq!(out[0], 1);
        assert_eq!(out[1], 0);
        let data = pack("0101");
        let mut r = BitReader::new(&data);
        let mut out = [0i32; 16];
        let mut qm = [0i32; 16];
        qm[0] = 192;
        let total = decode_residual(&mut r, 16, 0, false, &ZIGZAG, Some(&qm), &mut out).unwrap();
        assert_eq!(total, 1);
        assert_eq!(out[0], (1 * 192 + 32) >> 6);
    }

    #[test]
    fn chroma_dc_two_trailing_ones_scan_order() {
        let data = pack("001011");
        let mut r = BitReader::new(&data);
        let mut out = [0i32; 4];
        let total = decode_residual(&mut r, 4, 0, true, &[0, 1, 2, 3], None, &mut out).unwrap();
        assert_eq!(total, 2);
        assert_eq!(out[0], -1);
        assert_eq!(out[1], 1);
    }

    #[test]
    fn truncated_residual_fails() {
        let data = pack("");
        let mut r = BitReader::new(&data);
        let mut out = [0i32; 16];
        assert!(decode_residual(&mut r, 16, 0, false, &ZIGZAG, None, &mut out).is_err());
        let data = pack("0000000000000000000000");
        let mut r = BitReader::new(&data);
        assert!(decode_residual(&mut r, 16, 0, false, &ZIGZAG, None, &mut out).is_err());
    }
}
