//! ANGEL CRYPTO — SHA-256, HMAC-SHA-256 and PBKDF2-HMAC-SHA-256.
//!
//! This module exists for one job: turn a password into a salted hash that can
//! be stored on disk, and compare it again at login. It is plain `no_std` Rust
//! with no allocation and no `unsafe`, so the kernel can call it before the heap
//! matters and the host can test it against the published vectors
//! (`tests/crypto.rs`).
//!
//! What is here, and what is not:
//!
//! - SHA-256 as published in FIPS 180-4. Tested against the NIST vectors.
//! - HMAC-SHA-256 as published in RFC 2104 / RFC 4231. Tested against RFC 4231.
//! - PBKDF2 as published in RFC 8018, with HMAC-SHA-256 as the PRF. Tested
//!   against the RFC 7914 vectors.
//!
//! There is no SHA-1, no MD5, no AES, no random number generator and no TLS.
//! PBKDF2 is not memory hard: it only multiplies the attacker's cost by the
//! iteration count, which is why `login::PBKDF2_ITERATIONS` is a named,
//! documented number rather than a magic constant.

/// SHA-256 works on 64-byte blocks and produces 32 bytes.
pub const SHA256_BLOCK: usize = 64;
/// Digest length of SHA-256.
pub const SHA256_OUT: usize = 32;

/// Round constants: the first 32 bits of the fractional parts of the cube roots
/// of the first 64 primes (FIPS 180-4, section 4.2.2).
const K: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// Initial hash value: the first 32 bits of the fractional parts of the square
/// roots of the first eight primes (FIPS 180-4, section 5.3.3).
const H0: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

/// Streaming SHA-256 state. `update` may be called any number of times.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; SHA256_BLOCK],
    filled: usize,
    length: u64,
}

impl Sha256 {
    pub const fn new() -> Self {
        Self {
            state: H0,
            block: [0; SHA256_BLOCK],
            filled: 0,
            length: 0,
        }
    }

    /// Absorb more input.
    pub fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if self.filled > 0 {
            let take = (SHA256_BLOCK - self.filled).min(data.len());
            self.block[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == SHA256_BLOCK {
                let block = self.block;
                compress(&mut self.state, &block);
                self.filled = 0;
            }
        }
        while data.len() >= SHA256_BLOCK {
            let mut block = [0u8; SHA256_BLOCK];
            block.copy_from_slice(&data[..SHA256_BLOCK]);
            compress(&mut self.state, &block);
            data = &data[SHA256_BLOCK..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.filled = data.len();
        }
    }

    /// Finish and return the digest. The state is consumed: a finished hash is
    /// not reused, which keeps a caller from mixing two messages by accident.
    pub fn finish(mut self) -> [u8; SHA256_OUT] {
        let bits = self.length.wrapping_mul(8);
        let mut tail = [0u8; SHA256_BLOCK];
        tail[..self.filled].copy_from_slice(&self.block[..self.filled]);
        tail[self.filled] = 0x80;
        if self.filled >= SHA256_BLOCK - 8 {
            compress(&mut self.state, &tail);
            tail = [0u8; SHA256_BLOCK];
        }
        tail[SHA256_BLOCK - 8..].copy_from_slice(&bits.to_be_bytes());
        compress(&mut self.state, &tail);
        let mut out = [0u8; SHA256_OUT];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }
}

impl Default for Sha256 {
    fn default() -> Self {
        Self::new()
    }
}

/// One-shot SHA-256.
pub fn sha256(data: &[u8]) -> [u8; SHA256_OUT] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finish()
}

fn compress(state: &mut [u32; 8], block: &[u8; SHA256_BLOCK]) {
    let mut w = [0u32; 64];
    for index in 0..16 {
        w[index] = u32::from_be_bytes([
            block[index * 4],
            block[index * 4 + 1],
            block[index * 4 + 2],
            block[index * 4 + 3],
        ]);
    }
    for index in 16..64 {
        let s0 =
            w[index - 15].rotate_right(7) ^ w[index - 15].rotate_right(18) ^ (w[index - 15] >> 3);
        let s1 =
            w[index - 2].rotate_right(17) ^ w[index - 2].rotate_right(19) ^ (w[index - 2] >> 10);
        w[index] = w[index - 16]
            .wrapping_add(s0)
            .wrapping_add(w[index - 7])
            .wrapping_add(s1);
    }

    let mut a = state[0];
    let mut b = state[1];
    let mut c = state[2];
    let mut d = state[3];
    let mut e = state[4];
    let mut f = state[5];
    let mut g = state[6];
    let mut h = state[7];

    for index in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let choose = (e & f) ^ (!e & g);
        let temp1 = h
            .wrapping_add(s1)
            .wrapping_add(choose)
            .wrapping_add(K[index])
            .wrapping_add(w[index]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let majority = (a & b) ^ (a & c) ^ (b & c);
        let temp2 = s0.wrapping_add(majority);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(temp1);
        d = c;
        c = b;
        b = a;
        a = temp1.wrapping_add(temp2);
    }

    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

/// HMAC-SHA-256 as published in RFC 2104 with the key-hashing rule of RFC 4231:
/// a key longer than one block is hashed first, a shorter key is zero padded.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; SHA256_OUT] {
    let pads = hmac_pads(key);
    hmac_with_pads(&pads, message)
}

/// The inner and outer padded keys of one HMAC key. PBKDF2 derives these once
/// and reuses them for every iteration, which is most of why it is usable.
struct HmacPads {
    inner: [u8; SHA256_BLOCK],
    outer: [u8; SHA256_BLOCK],
}

fn hmac_pads(key: &[u8]) -> HmacPads {
    let mut block = [0u8; SHA256_BLOCK];
    if key.len() > SHA256_BLOCK {
        block[..SHA256_OUT].copy_from_slice(&sha256(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = [0u8; SHA256_BLOCK];
    let mut outer = [0u8; SHA256_BLOCK];
    for index in 0..SHA256_BLOCK {
        inner[index] = block[index] ^ 0x36;
        outer[index] = block[index] ^ 0x5c;
    }
    HmacPads { inner, outer }
}

fn hmac_with_pads(pads: &HmacPads, message: &[u8]) -> [u8; SHA256_OUT] {
    let mut inner = Sha256::new();
    inner.update(&pads.inner);
    inner.update(message);
    let inner = inner.finish();
    let mut outer = Sha256::new();
    outer.update(&pads.outer);
    outer.update(&inner);
    outer.finish()
}

/// PBKDF2-HMAC-SHA-256 (RFC 8018 section 5.2). Any output length is allowed;
/// each 32-byte block costs one extra PRF call with an incremented block index.
/// An iteration count of zero is treated as one, because the loop form of the
/// function is defined for one or more.
pub fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32, output: &mut [u8]) {
    let iterations = iterations.max(1);
    let pads = hmac_pads(password);
    for (index, chunk) in output.chunks_mut(SHA256_OUT).enumerate() {
        let counter = (index as u32).wrapping_add(1);
        let mut first = Sha256::new();
        first.update(&pads.inner);
        first.update(salt);
        first.update(&counter.to_be_bytes());
        let inner = first.finish();
        let mut outer = Sha256::new();
        outer.update(&pads.outer);
        outer.update(&inner);
        let mut block = outer.finish();
        let mut mixed = block;
        for _ in 1..iterations {
            let mut inner = Sha256::new();
            inner.update(&pads.inner);
            inner.update(&block);
            let inner = inner.finish();
            let mut outer = Sha256::new();
            outer.update(&pads.outer);
            outer.update(&inner);
            block = outer.finish();
            for (left, right) in mixed.iter_mut().zip(block.iter()) {
                *left ^= *right;
            }
        }
        let take = chunk.len().min(SHA256_OUT);
        chunk[..take].copy_from_slice(&mixed[..take]);
    }
}

/// Compare two byte strings without an early exit. The loop always runs over the
/// longer input, so the time taken does not show where the first difference is.
pub fn equal_constant_time(left: &[u8], right: &[u8]) -> bool {
    let mut difference = (left.len() ^ right.len()) as u8;
    let limit = left.len().max(right.len());
    for index in 0..limit {
        let a = left.get(index).copied().unwrap_or(0);
        let b = right.get(index).copied().unwrap_or(0);
        difference |= a ^ b;
    }
    difference == 0
}
