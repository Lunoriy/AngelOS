//! Bit reader for H.264 RBSP data (no_std, no dependencies).

#[derive(Clone)]
pub struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
    overrun: bool,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit_pos: 0, overrun: false }
    }

    pub fn overrun(&self) -> bool {
        self.overrun
    }

    pub fn bit_pos(&self) -> usize {
        self.bit_pos
    }

    pub fn bits_left(&self) -> usize {
        self.data.len().saturating_mul(8).saturating_sub(self.bit_pos)
    }

    pub fn byte_pos(&self) -> usize {
        (self.bit_pos + 7) / 8
    }

    pub fn read_bit(&mut self) -> u32 {
        if self.bit_pos >= self.data.len() * 8 {
            self.overrun = true;
            return 0;
        }
        let byte = self.data[self.bit_pos >> 3];
        let bit = (byte >> (7 - (self.bit_pos & 7))) & 1;
        self.bit_pos += 1;
        bit as u32
    }

    pub fn read_bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if n >= 32 {
            let hi = self.read_bits(16);
            let lo = self.read_bits(n - 16);
            return (hi << 16) | lo;
        }
        let mut v = 0u32;
        for _ in 0..n {
            v = (v << 1) | self.read_bit();
        }
        v
    }

    pub fn peek_bits(&self, n: u32) -> u32 {
        let mut pos = self.bit_pos;
        let total = self.data.len() * 8;
        let mut v = 0u32;
        for _ in 0..n {
            let b = if pos < total {
                let byte = self.data[pos >> 3];
                (byte >> (7 - (pos & 7))) & 1
            } else {
                0
            };
            v = (v << 1) | b as u32;
            pos += 1;
        }
        v
    }

    pub fn skip_bits(&mut self, n: usize) {
        if n > self.bits_left() {
            self.overrun = true;
        }
        self.bit_pos = self.bit_pos.saturating_add(n);
    }

    pub fn align_byte(&mut self) {
        let rem = self.bit_pos & 7;
        if rem != 0 {
            self.skip_bits(8 - rem);
        }
    }

    pub fn get_ue(&mut self) -> Result<u32, &'static str> {
        let mut zeros = 0u32;
        while self.read_bit() == 0 {
            if self.overrun {
                return Err("bitstream overrun");
            }
            zeros += 1;
            if zeros > 31 {
                return Err("exp-golomb code too long");
            }
        }
        if self.overrun {
            return Err("bitstream overrun");
        }
        if zeros == 0 {
            return Ok(0);
        }
        let suffix = self.read_bits(zeros);
        if self.overrun {
            return Err("bitstream overrun");
        }
        Ok(((1u32 << zeros) - 1) + suffix)
    }

    pub fn get_se(&mut self) -> Result<i32, &'static str> {
        let code = self.get_ue()?;
        if code & 1 == 1 {
            Ok(((code + 1) / 2) as i32)
        } else {
            Ok(-((code / 2) as i32))
        }
    }

    /// True if there is RBSP data before the rbsp_trailing_bits stop bit.
    pub fn more_rbsp_data(&self) -> bool {
        let total = self.data.len() * 8;
        if self.bit_pos >= total {
            return false;
        }
        let mut last_one = None;
        for pos in self.bit_pos..total {
            let byte = self.data[pos >> 3];
            let bit = (byte >> (7 - (pos & 7))) & 1;
            if bit == 1 {
                last_one = Some(pos);
            }
        }
        match last_one {
            None => false,
            Some(p) => {
                let idx = p - self.bit_pos;
                let trailing_zeros = total - 1 - p;
                if idx == 0 && trailing_zeros < 8 {
                    false
                } else {
                    true
                }
            }
        }
    }
}

/// Remove H.264 emulation prevention bytes from a NAL payload.
pub fn rbsp_from_ebsp(data: &[u8]) -> alloc::vec::Vec<u8> {
    use alloc::vec::Vec;
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0u8;
    for &b in data {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        out.push(b);
        if b == 0 {
            zeros = zeros.saturating_add(1);
        } else {
            zeros = 0;
        }
    }
    out
}

pub fn split_annex_b(data: &[u8]) -> alloc::vec::Vec<&[u8]> {
    use alloc::vec::Vec;
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut start: Option<usize> = None;
    while i + 2 < data.len() {
        let sc3 = data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1;
        let sc4 = i + 3 < data.len()
            && data[i] == 0
            && data[i + 1] == 0
            && data[i + 2] == 0
            && data[i + 3] == 1;
        if sc3 || sc4 {
            if let Some(s) = start {
                if i > s {
                    out.push(&data[s..i]);
                }
            }
            i += if sc4 { 4 } else { 3 };
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        if s < data.len() {
            out.push(&data[s..]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn exp_golomb_unsigned_and_signed() {
        let data = pack("1 010 011 00100");
        let mut r = BitReader::new(&data);
        assert_eq!(r.get_ue(), Ok(0));
        assert_eq!(r.get_ue(), Ok(1));
        assert_eq!(r.get_ue(), Ok(2));
        assert_eq!(r.get_ue(), Ok(3));
        let data = pack("1 010 011 00100 00101");
        let mut r = BitReader::new(&data);
        assert_eq!(r.get_se(), Ok(0));
        assert_eq!(r.get_se(), Ok(1));
        assert_eq!(r.get_se(), Ok(-1));
        assert_eq!(r.get_se(), Ok(2));
        assert_eq!(r.get_se(), Ok(-2));
        let data = pack("000000000000000000000000000000000");
        let mut r = BitReader::new(&data);
        assert!(r.get_ue().is_err());
    }

    #[test]
    fn bit_positions_and_alignment() {
        let data = [0b1011_0100u8];
        let mut r = BitReader::new(&data);
        assert_eq!(r.bits_left(), 8);
        assert_eq!(r.peek_bits(3), 0b101);
        assert_eq!(r.read_bits(2), 0b10);
        assert_eq!(r.bit_pos(), 2);
        assert_eq!(r.byte_pos(), 1);
        r.align_byte();
        assert_eq!(r.bits_left(), 0);
        assert_eq!(r.read_bit(), 0);
        assert!(r.overrun());
    }

    #[test]
    fn rbsp_removes_emulation_prevention_and_splits_annex_b() {
        assert_eq!(rbsp_from_ebsp(&[0, 0, 3, 1, 0, 0, 3, 0]), alloc::vec![0, 0, 1, 0, 0, 0]);
        let data = [0, 0, 0, 1, 0x67, 0xAA, 0, 0, 1, 0x68, 0xBB];
        let nals = split_annex_b(&data);
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0], &[0x67, 0xAA]);
        assert_eq!(nals[1], &[0x68, 0xBB]);
    }
}
