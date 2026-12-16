//! ANGEL PKG SIG — Ed25519 and minisign verification for package data.
//!
//! The release key from `docs/keys/angelos-release.pub` is an Ed25519 key in
//! the minisign format. This module implements the parts the kernel needs to
//! verify a signed index or package without a C library or a crate: SHA-512,
//! BLAKE2b-512 (the prehashed minisign mode), Ed25519 verification and the
//! minisign file text.
//!
//! Only verification lives here. There is no key generation and no signing:
//! the private half of the release key stays outside this repository.
//! Every failure is a refusal; a truncated or malformed signature is never
//! treated as "close enough".

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::pkg::STREAM_BUFFER_BYTES;

/// SHA-512 round constants, FIPS 180-4.
const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

const SHA512_IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

/// Incremental SHA-512.
pub struct Sha512 {
    state: [u64; 8],
    buffer: [u8; 128],
    buffer_len: usize,
    total_len: u128,
}

impl Sha512 {
    pub const fn new() -> Self {
        Sha512 {
            state: SHA512_IV,
            buffer: [0; 128],
            buffer_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u128);
        if self.buffer_len > 0 {
            let take = (128 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 128 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 128 {
            let mut block = [0u8; 128];
            block.copy_from_slice(&data[..128]);
            self.compress(&block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    pub fn finish(mut self) -> [u8; 64] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buffer_len <= 112 {
            112 - self.buffer_len
        } else {
            128 - self.buffer_len + 112
        };
        let zeros = [0u8; 128];
        let mut left = pad_len;
        while left > 0 {
            let take = left.min(zeros.len());
            self.update(&zeros[..take]);
            left -= take;
        }
        self.update(&bit_len.to_be_bytes());
        let mut out = [0u8; 64];
        for index in 0..8 {
            out[index * 8..index * 8 + 8].copy_from_slice(&self.state[index].to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 128]) {
        let mut w = [0u64; 80];
        for index in 0..16 {
            let offset = index * 8;
            w[index] = u64::from_be_bytes([
                block[offset],
                block[offset + 1],
                block[offset + 2],
                block[offset + 3],
                block[offset + 4],
                block[offset + 5],
                block[offset + 6],
                block[offset + 7],
            ]);
        }
        for index in 16..80 {
            let s0 = w[index - 15].rotate_right(1)
                ^ w[index - 15].rotate_right(8)
                ^ (w[index - 15] >> 7);
            let s1 =
                w[index - 2].rotate_right(19) ^ w[index - 2].rotate_right(61) ^ (w[index - 2] >> 6);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let mut a = self.state[0];
        let mut b = self.state[1];
        let mut c = self.state[2];
        let mut d = self.state[3];
        let mut e = self.state[4];
        let mut f = self.state[5];
        let mut g = self.state[6];
        let mut h = self.state[7];
        for index in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA512_K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// Incremental BLAKE2b-512 without a key, as used by minisign's prehashed
/// mode (RFC 7693).
pub struct Blake2b512 {
    h: [u64; 8],
    buffer: [u8; 128],
    used: usize,
    total: u128,
}

const IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];
const SIGMA: [[usize; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

fn mix(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize, x: u64, y: u64) {
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(x);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = v[a].wrapping_add(v[b]).wrapping_add(y);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = v[c].wrapping_add(v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

fn compress(h: &mut [u64; 8], block: &[u8; 128], counter: u128, last: bool) {
    let mut m = [0u64; 16];
    for index in 0..16 {
        let offset = index * 8;
        m[index] = u64::from_le_bytes([
            block[offset],
            block[offset + 1],
            block[offset + 2],
            block[offset + 3],
            block[offset + 4],
            block[offset + 5],
            block[offset + 6],
            block[offset + 7],
        ]);
    }
    let mut v = [0u64; 16];
    v[0..8].copy_from_slice(h);
    v[8..16].copy_from_slice(&IV);
    v[12] ^= counter as u64;
    v[13] ^= (counter >> 64) as u64;
    if last {
        v[14] ^= u64::MAX;
    }
    for round in 0..12 {
        let s = &SIGMA[round % 10];
        mix(&mut v, 0, 4, 8, 12, m[s[0]], m[s[1]]);
        mix(&mut v, 1, 5, 9, 13, m[s[2]], m[s[3]]);
        mix(&mut v, 2, 6, 10, 14, m[s[4]], m[s[5]]);
        mix(&mut v, 3, 7, 11, 15, m[s[6]], m[s[7]]);
        mix(&mut v, 0, 5, 10, 15, m[s[8]], m[s[9]]);
        mix(&mut v, 1, 6, 11, 12, m[s[10]], m[s[11]]);
        mix(&mut v, 2, 7, 8, 13, m[s[12]], m[s[13]]);
        mix(&mut v, 3, 4, 9, 14, m[s[14]], m[s[15]]);
    }
    for index in 0..8 {
        h[index] ^= v[index] ^ v[index + 8];
    }
}


impl Blake2b512 {
    pub fn new() -> Self {
        let mut h = IV;
        h[0] ^= 0x0101_0000 ^ 64;
        Self { h, buffer: [0; 128], used: 0, total: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.used == 128 {
                compress(&mut self.h, &self.buffer, self.total, false);
                self.used = 0;
            }
            let take = (128 - self.used).min(data.len());
            self.buffer[self.used..self.used + take].copy_from_slice(&data[..take]);
            self.used += take;
            self.total += take as u128;
            data = &data[take..];
        }
    }

    pub fn finish(mut self) -> [u8; 64] {
        // The last block may be partial; bytes past `used` still hold an older
        // block and must not be hashed.
        for byte in self.buffer[self.used..].iter_mut() {
            *byte = 0;
        }
        compress(&mut self.h, &self.buffer, self.total, true);
        let mut out = [0u8; 64];
        for index in 0..8 {
            out[index * 8..index * 8 + 8].copy_from_slice(&self.h[index].to_le_bytes());
        }
        out
    }
}

pub fn blake2b512(data: &[u8]) -> [u8; 64] {
    let mut state = Blake2b512::new();
    state.update(data);
    state.finish()
}

// ---------------------------------------------------------------------------
// Field arithmetic modulo 2^255 - 19, radix 2^51.
// ---------------------------------------------------------------------------

const MASK51: u64 = (1 << 51) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Fe = Fe([0; 5]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn reduce(c: [u128; 5]) -> Fe {
        let mut out = [0u64; 5];
        let mut carry: u128 = 0;
        for index in 0..5 {
            let value = c[index] + carry;
            out[index] = (value & MASK51 as u128) as u64;
            carry = value >> 51;
        }
        while carry != 0 {
            let value = out[0] as u128 + carry * 19;
            out[0] = (value & MASK51 as u128) as u64;
            carry = value >> 51;
            let mut index = 1;
            while carry != 0 && index < 5 {
                let value = out[index] as u128 + carry;
                out[index] = (value & MASK51 as u128) as u64;
                carry = value >> 51;
                index += 1;
            }
        }
        Fe(out)
    }

    fn add(self, other: Fe) -> Fe {
        let mut c = [0u128; 5];
        for index in 0..5 {
            c[index] = self.0[index] as u128 + other.0[index] as u128;
        }
        Fe::reduce(c)
    }

    fn sub(self, other: Fe) -> Fe {
        const P: [u64; 5] = [MASK51 - 18, MASK51, MASK51, MASK51, MASK51];
        let mut c = [0u128; 5];
        for index in 0..5 {
            c[index] = self.0[index] as u128 + 4 * (P[index] as u128) - other.0[index] as u128;
        }
        Fe::reduce(c)
    }

    fn mul(self, other: Fe) -> Fe {
        let a = self.0;
        let b = other.0;
        let b1 = b[1] as u128 * 19;
        let b2 = b[2] as u128 * 19;
        let b3 = b[3] as u128 * 19;
        let b4 = b[4] as u128 * 19;
        let c0 = a[0] as u128 * b[0] as u128
            + a[1] as u128 * b4
            + a[2] as u128 * b3
            + a[3] as u128 * b2
            + a[4] as u128 * b1;
        let c1 = a[0] as u128 * b[1] as u128
            + a[1] as u128 * b[0] as u128
            + a[2] as u128 * b4
            + a[3] as u128 * b3
            + a[4] as u128 * b2;
        let c2 = a[0] as u128 * b[2] as u128
            + a[1] as u128 * b[1] as u128
            + a[2] as u128 * b[0] as u128
            + a[3] as u128 * b4
            + a[4] as u128 * b3;
        let c3 = a[0] as u128 * b[3] as u128
            + a[1] as u128 * b[2] as u128
            + a[2] as u128 * b[1] as u128
            + a[3] as u128 * b[0] as u128
            + a[4] as u128 * b4;
        let c4 = a[0] as u128 * b[4] as u128
            + a[1] as u128 * b[3] as u128
            + a[2] as u128 * b[2] as u128
            + a[3] as u128 * b[1] as u128
            + a[4] as u128 * b[0] as u128;
        Fe::reduce([c0, c1, c2, c3, c4])
    }

    fn square(self) -> Fe {
        self.mul(self)
    }

    fn neg(self) -> Fe {
        Fe::ZERO.sub(self)
    }

    fn pow(self, exponent: &[u8; 32]) -> Fe {
        let mut result = Fe::ONE;
        let mut base = self;
        for bit_index in 0..256 {
            let bit = (exponent[bit_index / 8] >> (bit_index % 8)) & 1;
            if bit == 1 {
                result = result.mul(base);
            }
            base = base.square();
        }
        result
    }

    fn to_bytes(self) -> [u8; 32] {
        let mut h = self.0;
        let mut carry = 0u64;
        for index in 0..5 {
            let value = h[index] + carry;
            h[index] = value & MASK51;
            carry = value >> 51;
        }
        let value = h[0] + carry * 19;
        h[0] = value & MASK51;
        carry = value >> 51;
        for index in 1..5 {
            let value = h[index] + carry;
            h[index] = value & MASK51;
            carry = value >> 51;
        }
        let mut q = (h[0] + 19) >> 51;
        q = (h[1] + q) >> 51;
        q = (h[2] + q) >> 51;
        q = (h[3] + q) >> 51;
        q = (h[4] + q) >> 51;
        let value = h[0] + 19 * q;
        h[0] = value & MASK51;
        carry = value >> 51;
        for index in 1..5 {
            let value = h[index] + carry;
            h[index] = value & MASK51;
            carry = value >> 51;
        }
        let mut out = [0u8; 32];
        for index in 0..5 {
            let limb = h[index];
            for offset in 0..51 {
                let bit_index = index * 51 + offset;
                if bit_index < 255 && ((limb >> offset) & 1) != 0 {
                    out[bit_index / 8] |= 1 << (bit_index % 8);
                }
            }
        }
        out
    }

    fn from_bytes_canonical(bytes: &[u8; 32]) -> Option<Fe> {
        let mut limbs = [0u64; 5];
        for index in 0..5 {
            let mut value = 0u64;
            for offset in 0..51 {
                let bit_index = index * 51 + offset;
                if bit_index < 255 {
                    let bit = (bytes[bit_index / 8] >> (bit_index % 8)) & 1;
                    value |= (bit as u64) << offset;
                }
            }
            limbs[index] = value;
        }
        let fe = Fe(limbs);
        if fe.to_bytes() != *bytes {
            return None;
        }
        Some(fe)
    }

    fn is_zero(self) -> bool {
        self.to_bytes() == [0u8; 32]
    }

    fn is_negative(self) -> bool {
        self.to_bytes()[0] & 1 == 1
    }
}

const EXP_SQRT: [u8; 32] = {
    let mut exponent = [0xffu8; 32];
    exponent[0] = 0xfd;
    exponent[31] = 0x0f;
    exponent
};

const D: Fe = Fe([
    929955233495203,
    466365720129213,
    1662059464998953,
    2033849074728123,
    1442794654840575,
]);
const D2: Fe = Fe([
    1859910466990425,
    932731440258426,
    1072319116312658,
    1815898335770999,
    633789495995903,
]);
const SQRT_M1: Fe = Fe([
    1718705420411056,
    234908883556509,
    2233514472574048,
    2117202627021982,
    765476049583133,
]);
const BASE_X: Fe = Fe([
    1738742601995546,
    1146398526822698,
    2070867633025821,
    562264141797630,
    587772402128613,
]);
const BASE_Y: Fe = Fe([
    1801439850948184,
    1351079888211148,
    450359962737049,
    900719925474099,
    1801439850948198,
]);

#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl Point {
    const IDENTITY: Point = Point {
        x: Fe::ZERO,
        y: Fe::ONE,
        z: Fe::ONE,
        t: Fe::ZERO,
    };

    fn base() -> Point {
        Point {
            x: BASE_X,
            y: BASE_Y,
            z: Fe::ONE,
            t: BASE_X.mul(BASE_Y),
        }
    }

    fn add(self, other: Point) -> Point {
        let a = self.y.sub(self.x).mul(other.y.sub(other.x));
        let b = self.y.add(self.x).mul(other.y.add(other.x));
        let c = self.t.mul(other.t).mul(D2);
        let zz = self.z.mul(other.z);
        let d = zz.add(zz);
        let e = b.sub(a);
        let f = d.sub(c);
        let g = d.add(c);
        let h = b.add(a);
        Point {
            x: e.mul(f),
            y: g.mul(h),
            t: e.mul(h),
            z: f.mul(g),
        }
    }

    fn scalar_mul(self, scalar: &[u8; 32]) -> Point {
        let mut result = Point::IDENTITY;
        let mut base = self;
        for bit_index in 0..256 {
            if ((scalar[bit_index / 8] >> (bit_index % 8)) & 1) == 1 {
                result = result.add(base);
            }
            base = base.add(base);
        }
        result
    }

    fn equals(self, other: Point) -> bool {
        self.x.mul(other.z).to_bytes() == other.x.mul(self.z).to_bytes()
            && self.y.mul(other.z).to_bytes() == other.y.mul(self.z).to_bytes()
    }

    fn decompress(bytes: &[u8; 32]) -> Option<Point> {
        let sign = (bytes[31] >> 7) & 1 == 1;
        let mut masked = *bytes;
        masked[31] &= 0x7f;
        let y = Fe::from_bytes_canonical(&masked)?;
        let y2 = y.square();
        let u = y2.sub(Fe::ONE);
        let v = D.mul(y2).add(Fe::ONE);
        let v3 = v.square().mul(v);
        let v7 = v3.square().mul(v);
        let mut x = u.mul(v3).mul(u.mul(v7).pow(&EXP_SQRT));
        let check = v.mul(x.square());
        if check.to_bytes() == u.to_bytes() {
            // x is a square root of u/v
        } else if check.to_bytes() == u.neg().to_bytes() {
            x = x.mul(SQRT_M1);
            if v.mul(x.square()).to_bytes() != u.to_bytes() {
                return None;
            }
        } else {
            return None;
        }
        if x.is_zero() && sign {
            return None;
        }
        if x.is_negative() != sign {
            x = x.neg();
        }
        Some(Point {
            x,
            y,
            z: Fe::ONE,
            t: x.mul(y),
        })
    }
}

// L = 2^252 + 27742317777372353535851937790883648493, little-endian limbs.
const L_LIMBS: [u64; 5] = [
    0x5812631a5cf5d3ed,
    0x14def9dea2f79cd6,
    0,
    0x1000000000000000,
    0,
];

const L_BYTES: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
];

fn scalar_less_than_l(bytes: &[u8]) -> bool {
    for index in (0..32).rev() {
        if bytes[index] < L_BYTES[index] {
            return true;
        }
        if bytes[index] > L_BYTES[index] {
            return false;
        }
    }
    false
}

fn scalar_ge_l(r: &[u64; 5]) -> bool {
    for index in (0..5).rev() {
        if r[index] > L_LIMBS[index] {
            return true;
        }
        if r[index] < L_LIMBS[index] {
            return false;
        }
    }
    true
}

fn scalar_sub_l(r: &mut [u64; 5]) {
    let mut borrow = 0u64;
    for index in 0..5 {
        let (value, borrow1) = r[index].overflowing_sub(L_LIMBS[index]);
        let (value, borrow2) = value.overflowing_sub(borrow);
        r[index] = value;
        borrow = (borrow1 as u64) + (borrow2 as u64);
    }
}

fn scalar_reduce_mod_l(hash: &[u8; 64]) -> [u8; 32] {
    let mut r = [0u64; 5];
    for bit_index in (0..512).rev() {
        let mut carry = ((hash[bit_index / 8] >> (bit_index % 8)) & 1) as u64;
        for index in 0..5 {
            let next = r[index] >> 63;
            r[index] = (r[index] << 1) | carry;
            carry = next;
        }
        if scalar_ge_l(&r) {
            scalar_sub_l(&mut r);
        }
    }
    let mut out = [0u8; 32];
    for index in 0..4 {
        out[index * 8..index * 8 + 8].copy_from_slice(&r[index].to_le_bytes());
    }
    out
}

/// Verify an Ed25519 signature over `message` (RFC 8032).
pub fn ed25519_verify(public_key: &[u8; 32], message: &[u8], signature: &[u8; 64]) -> bool {
    let mut hasher = Sha512::new();
    hasher.update(&signature[..32]);
    hasher.update(public_key);
    hasher.update(message);
    ed25519_verify_hash(public_key, signature, &hasher.finish())
}

fn ed25519_verify_hash(public_key: &[u8; 32], signature: &[u8; 64], hash: &[u8; 64]) -> bool {
    if !scalar_less_than_l(&signature[32..64]) {
        return false;
    }
    let Some(a) = Point::decompress(public_key) else {
        return false;
    };
    let mut r_bytes = [0u8; 32];
    r_bytes.copy_from_slice(&signature[..32]);
    let Some(r) = Point::decompress(&r_bytes) else {
        return false;
    };
    let k = scalar_reduce_mod_l(hash);
    let mut s = [0u8; 32];
    s.copy_from_slice(&signature[32..64]);
    let lhs = Point::base().scalar_mul(&s);
    let rhs = r.add(a.scalar_mul(&k));
    lhs.equals(rhs)
}

// ---------------------------------------------------------------------------
// minisign format.
// ---------------------------------------------------------------------------

/// Why a minisign check failed. Every variant is a refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigError {
    Io,
    Malformed,
    UnsupportedAlgorithm,
    WrongKeyId,
    BadSignature,
}

impl SigError {
    pub fn text(&self) -> &'static str {
        match self {
            SigError::Io => "the signed file could not be read",
            SigError::Malformed => "the signature file is malformed",
            SigError::UnsupportedAlgorithm => {
                "the signature uses an algorithm this build does not accept"
            }
            SigError::WrongKeyId => "the signature was made by a different key",
            SigError::BadSignature => "the signature does not match the bytes or the key",
        }
    }
}

/// A minisign public key: 8-byte key ID and the 32-byte Ed25519 key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PublicKey {
    pub key_id: [u8; 8],
    pub key: [u8; 32],
}

impl PublicKey {
    /// The key ID as minisign prints it: the stored bytes reversed, upper hex.
    pub fn key_id_text(&self) -> String {
        let mut text = String::with_capacity(16);
        for index in (0..8).rev() {
            text.push_str(&format!("{:02X}", self.key_id[index]));
        }
        text
    }
}

fn base64_decode(text: &str) -> Result<Vec<u8>, SigError> {
    let mut out = Vec::new();
    let mut accumulator: u32 = 0;
    let mut bits: u32 = 0;
    let mut padding = false;
    let mut symbols = 0usize;
    for byte in text.bytes() {
        match byte {
            b'\r' | b'\n' | b' ' | b'\t' => continue,
            b'=' => {
                padding = true;
                continue;
            }
            _ => {}
        }
        if padding {
            return Err(SigError::Malformed);
        }
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(SigError::Malformed),
        };
        accumulator = (accumulator << 6) | value as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((accumulator >> bits) as u8);
            accumulator &= (1u32 << bits) - 1;
        }
        symbols += 1;
    }
    if symbols == 0 || (bits > 0 && accumulator != 0) {
        return Err(SigError::Malformed);
    }
    Ok(out)
}

/// Parse the two-line minisign public key file.
pub fn parse_public_key(text: &str) -> Result<PublicKey, SigError> {
    let mut body: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.strip_suffix('\r').unwrap_or(raw);
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("untrusted comment:") {
            if body.is_some() {
                return Err(SigError::Malformed);
            }
            continue;
        }
        if body.is_some() {
            return Err(SigError::Malformed);
        }
        body = Some(trimmed);
    }
    let body = body.ok_or(SigError::Malformed)?;
    let bytes = base64_decode(body)?;
    if bytes.len() != 42 || &bytes[0..2] != b"Ed" {
        return Err(SigError::Malformed);
    }
    let mut key_id = [0u8; 8];
    key_id.copy_from_slice(&bytes[2..10]);
    let mut key = [0u8; 32];
    key.copy_from_slice(&bytes[10..42]);
    Ok(PublicKey { key_id, key })
}

/// Parsed fields of a minisign signature file.
struct ParsedMinisig<'a> {
    algorithm: [u8; 2],
    signature: [u8; 64],
    global_signature: [u8; 64],
    trusted_comment: &'a str,
}

fn parse_minisign<'a>(public_key: &PublicKey, signature_text: &'a str) -> Result<ParsedMinisig<'a>, SigError> {
    let mut lines = signature_text
        .lines()
        .map(|line| line.strip_suffix('\r').unwrap_or(line));
    let untrusted = lines.next().ok_or(SigError::Malformed)?;
    if !untrusted.trim_start().starts_with("untrusted comment:") {
        return Err(SigError::Malformed);
    }
    let signature_line = loop {
        let line = lines.next().ok_or(SigError::Malformed)?;
        if !line.trim().is_empty() {
            break line;
        }
    };
    let signature_bytes = base64_decode(signature_line.trim())?;
    if signature_bytes.len() != 74 {
        return Err(SigError::Malformed);
    }
    let algorithm = [signature_bytes[0], signature_bytes[1]];
    let key_id = &signature_bytes[2..10];
    if key_id != public_key.key_id {
        return Err(SigError::WrongKeyId);
    }
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&signature_bytes[10..74]);

    let trusted_line = loop {
        let line = lines.next().ok_or(SigError::Malformed)?;
        if !line.trim().is_empty() {
            break line;
        }
    };
    let Some(rest) = trusted_line.strip_prefix("trusted comment:") else {
        return Err(SigError::Malformed);
    };
    let trusted_comment = rest.strip_prefix(' ').unwrap_or(rest);

    let global_line = loop {
        let line = lines.next().ok_or(SigError::Malformed)?;
        if !line.trim().is_empty() {
            break line;
        }
    };
    let global_bytes = base64_decode(global_line.trim())?;
    if global_bytes.len() != 64 {
        return Err(SigError::Malformed);
    }
    for leftover in lines {
        if !leftover.trim().is_empty() {
            return Err(SigError::Malformed);
        }
    }
    let mut global_signature = [0u8; 64];
    global_signature.copy_from_slice(&global_bytes);

    Ok(ParsedMinisig { algorithm, signature, global_signature, trusted_comment })
}

/// Verify a minisign signature file over `message` with `public_key`.
///
/// Supports the legacy raw mode (`Ed`) and the prehashed BLAKE2b-512 mode
/// (`ED`), and checks both the message signature and the global signature over
/// the trusted comment.
pub fn verify_minisign(
    public_key: &PublicKey,
    signature_text: &str,
    message: &[u8],
) -> Result<(), SigError> {
    let ParsedMinisig { algorithm, signature, global_signature, trusted_comment } =
        parse_minisign(public_key, signature_text)?;
    let signed_ok = match algorithm {
        [b'E', b'd'] => ed25519_verify(&public_key.key, message, &signature),
        [b'E', b'D'] => {
            let digest = blake2b512(message);
            ed25519_verify(&public_key.key, &digest, &signature)
        }
        _ => return Err(SigError::UnsupportedAlgorithm),
    };
    if !signed_ok {
        return Err(SigError::BadSignature);
    }
    let mut global_message = Vec::with_capacity(64 + trusted_comment.len());
    global_message.extend_from_slice(&signature);
    global_message.extend_from_slice(trusted_comment.as_bytes());
    if !ed25519_verify(&public_key.key, &global_message, &global_signature) {
        return Err(SigError::BadSignature);
    }
    Ok(())
}

/// Verify a minisign file while reading the signed file from disk in chunks
/// of at most [`STREAM_BUFFER_BYTES`]. The reader receives an offset and a
/// buffer, writes at most `out.len()` bytes and returns the number written;
/// zero bytes or more than requested is an I/O error.
pub fn verify_minisign_reader(
    public_key: &PublicKey,
    signature_text: &str,
    size: usize,
    mut read: impl FnMut(usize, &mut [u8]) -> Result<usize, ()>,
) -> Result<(), SigError> {
    let ParsedMinisig { algorithm, signature, global_signature, trusted_comment } =
        parse_minisign(public_key, signature_text)?;
    if algorithm != [b'E', b'd'] && algorithm != [b'E', b'D'] {
        return Err(SigError::UnsupportedAlgorithm);
    }
    let mut raw_hash = Sha512::new();
    raw_hash.update(&signature[..32]);
    raw_hash.update(&public_key.key);
    let mut prehash = Blake2b512::new();
    let mut buffer = [0u8; STREAM_BUFFER_BYTES];
    let mut offset = 0usize;
    while offset < size {
        let count = (size - offset).min(buffer.len());
        let got = read(offset, &mut buffer[..count]).map_err(|_| SigError::Io)?;
        if got == 0 || got > count {
            return Err(SigError::Io);
        }
        if algorithm == [b'E', b'd'] {
            raw_hash.update(&buffer[..got]);
        } else {
            prehash.update(&buffer[..got]);
        }
        offset += got;
    }
    let signed_ok = if algorithm == [b'E', b'd'] {
        ed25519_verify_hash(&public_key.key, &signature, &raw_hash.finish())
    } else {
        ed25519_verify(&public_key.key, &prehash.finish(), &signature)
    };
    if !signed_ok { return Err(SigError::BadSignature); }
    let mut global_message = Vec::with_capacity(64 + trusted_comment.len());
    global_message.extend_from_slice(&signature);
    global_message.extend_from_slice(trusted_comment.as_bytes());
    if !ed25519_verify(&public_key.key, &global_message, &global_signature) {
        return Err(SigError::BadSignature);
    }
    Ok(())
}

#[cfg(test)]
mod host_tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut index = 0;
        while index + 1 < bytes.len() {
            out.push((hex_value(bytes[index]) << 4) | hex_value(bytes[index + 1]));
            index += 2;
        }
        out
    }

    fn hex_value(byte: u8) -> u8 {
        match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => 0,
        }
    }

    #[test]
    fn sha512_and_blake2b_vectors() {
        let mut hasher = Sha512::new();
        hasher.update(b"abc");
        let digest = hasher.finish();
        assert_eq!(
            digest.to_vec(),
            hex("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")
        );
        assert_eq!(
            blake2b512(b"abc").to_vec(),
            hex("ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d17d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923")
        );
        assert_eq!(
            blake2b512(b"").to_vec(),
            hex("786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce")
        );
    }

    #[test]
    fn ed25519_rfc8032_vectors() {
        let public: [u8; 32] =
            hex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
                .try_into()
                .unwrap();
        let signature: [u8; 64] = hex("e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b")
            .try_into()
            .unwrap();
        assert!(ed25519_verify(&public, b"", &signature));
        assert!(!ed25519_verify(&public, b"x", &signature));

        let public2: [u8; 32] =
            hex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
                .try_into()
                .unwrap();
        let signature2: [u8; 64] = hex("92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00")
            .try_into()
            .unwrap();
        assert!(ed25519_verify(&public2, &[0x72], &signature2));

        let public3: [u8; 32] =
            hex("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025")
                .try_into()
                .unwrap();
        let signature3: [u8; 64] = hex("6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a")
            .try_into()
            .unwrap();
        assert!(ed25519_verify(&public3, &[0xaf, 0x82], &signature3));
    }

    #[test]
    fn minisign_real_vectors() {
        let public_text = "untrusted comment: minisign public key 5374C69BEA489213\nRWQTkkjqm8Z0UxdGYa3YFVh8KT4cwlRwuBYxoWQOGUqxtU6wyXmUrFJ4\n";
        let public = parse_public_key(public_text).unwrap();
        assert_eq!(public.key_id_text(), "5374C69BEA489213");
        let default_sig = "untrusted comment: test untrusted\nRUQTkkjqm8Z0U8y+vuThryTyBmTreLXjJgt4GhaoJrq9f/Q1gMI3NbhYMcwuvpaGaStkL++yFcvHRkg0k6Llz0EBewbtCqmR+wk=\ntrusted comment: test trusted comment\nqF+Z6vc5BI9ExePEejfbSfVh0TI2PSc1x63kXMiXqIY0ZyHl1Ax47tAvVrrCSeGoHqo01mrrTgHZxnSczeGzDg==\n";
        verify_minisign(&public, default_sig, b"hello index\n").expect("prehashed signature");
        let legacy_sig = "untrusted comment: test untrusted\nRWQTkkjqm8Z0UxRK6MHOBrFUQSzavVqk5GMyAbftC39NAmzfHknE9kfMdkjPOjaZea9HEMTlvdSYfLB0qu3HhlDyvIIFo0pRkQs=\ntrusted comment: test trusted comment\nfEz/1qvxJlG2x2v/xDci7I+pgnN7M/VB7rZogt+lHXKMDzJQqkxB8q5s8qh88HuAPxLoz0thGu4s+k8uto/1Cg==\n";
        verify_minisign(&public, legacy_sig, b"hello index\n").expect("legacy signature");
        assert_eq!(
            verify_minisign(&public, default_sig, b"hello index?").unwrap_err(),
            SigError::BadSignature
        );
        let bad_sig = default_sig.replace("qF+Z6vc5", "qF+Z6vc6");
        assert!(verify_minisign(&public, &bad_sig, b"hello index\n").is_err());
    }

    #[test]
    fn release_key_parses() {
        let key = parse_public_key(include_str!("../../docs/keys/angelos-release.pub")).unwrap();
        assert_eq!(key.key_id_text(), "528903C2D3F6CC92");
    }
}
