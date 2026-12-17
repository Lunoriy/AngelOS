//! The cryptography the TLS 1.3 client needs, and nothing else.
//!
//! The pieces: SHA-256, SHA-1 (for OCSP CertID hashes), HMAC-SHA256 and HKDF for
//! the key schedule, AES-128-GCM and ChaCha20-Poly1305 for the records, and
//! X25519 for the key exchange. They are written for a `no_std` kernel, so they
//! panic only on a programming error (a wrong-length input is rejected with
//! `false` or `None`).
//!
//! This is the part of the browser where a mistake is not cosmetic, so each
//! primitive is checked against published vectors on the host:
//! FIPS 180-4 for SHA-256, RFC 5869 for HKDF, FIPS 197 for AES, the GCM
//! specification for AES-128-GCM and RFC 7748 for X25519. The vectors live in
//! `tests/tls13.rs`; none of them touches a network.
//!
//! What is here is not a general-purpose library: there is no AES decryption, no
//! other key size, no other curve and no constant-time claim beyond the two
//! places where it matters (the X25519 ladder and the finished-value compare).

// ---------------------------------------------------------------------------
// SHA-256 (FIPS 180-4).
// ---------------------------------------------------------------------------

const SHA256_INIT: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256. The transcript hash of a handshake is built with this.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    buffered: usize,
    length: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Sha256 {
            state: SHA256_INIT,
            block: [0u8; 64],
            buffered: 0,
            length: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        if self.buffered > 0 {
            let need = 64 - self.buffered;
            let take = need.min(data.len());
            self.block[self.buffered..self.buffered + take].copy_from_slice(&data[..take]);
            self.buffered += take;
            data = &data[take..];
            if self.buffered == 64 {
                let block = self.block;
                self.compress(&block);
                self.buffered = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.block[..data.len()].copy_from_slice(data);
            self.buffered = data.len();
        }
    }

    /// Finish the hash. The value is a plain array, so the caller can keep it.
    pub fn finish(mut self) -> [u8; 32] {
        let bits = self.length.wrapping_mul(8);
        self.update(&[0x80]);
        // `update` counted the marker byte, so the padding length is computed
        // from the buffer position, not from `length`.
        while self.buffered != 56 {
            self.update(&[0x00]);
        }
        // `update` adds 8 to the length for the length field; write it directly
        // instead so the digest is over the real byte count.
        self.block[56..64].copy_from_slice(&bits.to_be_bytes());
        let block = self.block;
        self.compress(&block);
        let mut out = [0u8; 32];
        for (index, word) in self.state.iter().enumerate() {
            out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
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
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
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
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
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

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(data);
    hash.finish()
}

// ---------------------------------------------------------------------------
// SHA-1 (FIPS 180-4), used only for OCSP CertID issuer hashes (RFC 6960).
// ---------------------------------------------------------------------------

/// SHA-1 of `data`. OCSP responders commonly use SHA-1 in CertID; the OCSP
/// signature itself is still verified with SHA-256/384/512 and never SHA-1.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476, 0xc3d2e1f0];
    let bit_length = (data.len() as u64).wrapping_mul(8);
    let mut message = data.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_length.to_be_bytes());
    for block in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for index in 0..16 {
            let offset = index * 4;
            w[index] = u32::from_be_bytes([
                block[offset],
                block[offset + 1],
                block[offset + 2],
                block[offset + 3],
            ]);
        }
        for index in 16..80 {
            w[index] = (w[index - 3] ^ w[index - 8] ^ w[index - 14] ^ w[index - 16])
                .rotate_left(1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        for (index, word) in w.iter().enumerate() {
            let (f, k) = match index {
                0..=19 => ((b & c) | ((!b) & d), 0x5a827999),
                20..=39 => (b ^ c ^ d, 0x6ed9eba1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// HMAC-SHA256 and HKDF (RFC 2104, RFC 5869).
// ---------------------------------------------------------------------------

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&sha256(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    let mut outer = Sha256::new();
    let mut ipad = [0u8; 64];
    let mut opad = [0u8; 64];
    for index in 0..64 {
        ipad[index] = block[index] ^ 0x36;
        opad[index] = block[index] ^ 0x5c;
    }
    inner.update(&ipad);
    inner.update(data);
    outer.update(&opad);
    outer.update(&inner.finish());
    outer.finish()
}

pub fn hkdf_extract(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    let zero = [0u8; 32];
    let key = if salt.is_empty() { &zero[..] } else { salt };
    hmac_sha256(key, ikm)
}

/// HKDF-Expand. Returns false when `out` is longer than 255 blocks.
pub fn hkdf_expand(prk: &[u8; 32], info: &[u8], out: &mut [u8]) -> bool {
    if out.len() > 255 * 32 {
        return false;
    }
    let mut previous: [u8; 32] = [0u8; 32];
    let mut written = 0usize;
    let mut counter = 1u8;
    while written < out.len() {
        let mut input = alloc::vec::Vec::with_capacity(32 + info.len() + 1);
        if counter > 1 {
            input.extend_from_slice(&previous);
        }
        input.extend_from_slice(info);
        input.push(counter);
        previous = hmac_sha256(prk, &input);
        let copy = (out.len() - written).min(32);
        out[written..written + copy].copy_from_slice(&previous[..copy]);
        written += copy;
        counter = counter.wrapping_add(1);
    }
    true
}

/// `HKDF-Expand-Label` from TLS 1.3 (RFC 8446, section 7.1).
pub fn hkdf_expand_label(secret: &[u8; 32], label: &str, context: &[u8], out: &mut [u8]) -> bool {
    if label.len() > 249 || out.len() > 0xFFFF {
        return false;
    }
    let mut info = [0u8; 255 + 2 + 1];
    info[0..2].copy_from_slice(&(out.len() as u16).to_be_bytes());
    info[2] = (6 + label.len()) as u8;
    info[3..9].copy_from_slice(b"tls13 ");
    info[9..9 + label.len()].copy_from_slice(label.as_bytes());
    let length = 9 + label.len();
    info[length] = context.len() as u8;
    info[length + 1..length + 1 + context.len()].copy_from_slice(context);
    hkdf_expand(secret, &info[..length + 1 + context.len()], out)
}

/// Compare two byte strings without an early exit. Used for the Finished value.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for index in 0..left.len() {
        difference |= left[index] ^ right[index];
    }
    difference == 0
}

// ---------------------------------------------------------------------------
// AES-128, encryption only (FIPS 197).
// ---------------------------------------------------------------------------

fn xtime(value: u8) -> u8 {
    const_xtime(value)
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            product ^= a;
        }
        let high = a & 0x80;
        a <<= 1;
        if high != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    product
}

/// The AES S-box is one inversion in GF(2^8) followed by an affine map. It is
/// computed at compile time by `const fn`, so the table cannot contain a typo
/// and the kernel does not pay for the inversion on every block.
const SBOX: [u8; 256] = build_sbox();

const fn const_xtime(value: u8) -> u8 {
    (value << 1) ^ if value & 0x80 != 0 { 0x1b } else { 0x00 }
}

const fn const_gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut product = 0u8;
    let mut index = 0;
    while index < 8 {
        if b & 1 != 0 {
            product ^= a;
        }
        let high = a & 0x80;
        a <<= 1;
        if high != 0 {
            a ^= 0x1b;
        }
        b >>= 1;
        index += 1;
    }
    product
}

const fn build_sbox() -> [u8; 256] {
    let mut table = [0u8; 256];
    let mut value = 0usize;
    while value < 256 {
        let mut inverse = 0u8;
        if value != 0 {
            // value^254 is the multiplicative inverse in GF(2^8).
            inverse = value as u8;
            let mut step = 0;
            while step < 253 {
                inverse = const_gf_mul(inverse, value as u8);
                step += 1;
            }
        }
        let mut rotated = inverse;
        let mut result = inverse;
        let mut step = 0;
        while step < 4 {
            rotated = rotated.rotate_left(1);
            result ^= rotated;
            step += 1;
        }
        table[value] = result ^ 0x63;
        value += 1;
    }
    table
}

fn sbox(value: u8) -> u8 {
    SBOX[value as usize]
}

pub struct Aes128 {
    round_keys: [[u8; 16]; 11],
}

impl Aes128 {
    pub fn new(key: &[u8; 16]) -> Self {
        let mut expanded = [0u8; 176];
        expanded[..16].copy_from_slice(key);
        let mut produced = 16usize;
        let mut rcon = 0x01u8;
        let mut word = [0u8; 4];
        word.copy_from_slice(&key[12..16]);
        while produced < 176 {
            let mut temp = word;
            if produced % 16 == 0 {
                temp.rotate_left(1);
                for byte in temp.iter_mut() {
                    *byte = sbox(*byte);
                }
                temp[0] ^= rcon;
                rcon = xtime(rcon);
            }
            for index in 0..4 {
                word[index] = expanded[produced - 16 + index] ^ temp[index];
                expanded[produced + index] = word[index];
            }
            produced += 4;
        }
        let mut round_keys = [[0u8; 16]; 11];
        for round in 0..11 {
            round_keys[round].copy_from_slice(&expanded[round * 16..round * 16 + 16]);
        }
        Aes128 { round_keys }
    }

    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        xor_block(block, &self.round_keys[0]);
        for round in 1..10 {
            sub_bytes(block);
            shift_rows(block);
            mix_columns(block);
            xor_block(block, &self.round_keys[round]);
        }
        sub_bytes(block);
        shift_rows(block);
        xor_block(block, &self.round_keys[10]);
    }
}

fn xor_block(block: &mut [u8; 16], key: &[u8; 16]) {
    for index in 0..16 {
        block[index] ^= key[index];
    }
}

fn sub_bytes(block: &mut [u8; 16]) {
    for byte in block.iter_mut() {
        *byte = sbox(*byte);
    }
}

fn shift_rows(block: &mut [u8; 16]) {
    let copy = *block;
    // The state is column-major: byte at row r, column c is index r + 4 * c.
    for column in 0..4 {
        for row in 0..4 {
            block[row + 4 * column] = copy[row + 4 * ((column + row) % 4)];
        }
    }
}

fn mix_columns(block: &mut [u8; 16]) {
    for column in 0..4 {
        let index = 4 * column;
        let a0 = block[index];
        let a1 = block[index + 1];
        let a2 = block[index + 2];
        let a3 = block[index + 3];
        block[index] = xtime(a0) ^ (xtime(a1) ^ a1) ^ a2 ^ a3;
        block[index + 1] = a0 ^ xtime(a1) ^ (xtime(a2) ^ a2) ^ a3;
        block[index + 2] = a0 ^ a1 ^ xtime(a2) ^ (xtime(a3) ^ a3);
        block[index + 3] = (xtime(a0) ^ a0) ^ a1 ^ a2 ^ xtime(a3);
    }
}

// ---------------------------------------------------------------------------
// AES-128-GCM (NIST SP 800-38D).
// ---------------------------------------------------------------------------

pub struct Aes128Gcm {
    aes: Aes128,
    h: [u8; 16],
}

impl Aes128Gcm {
    pub fn new(key: &[u8; 16]) -> Self {
        let aes = Aes128::new(key);
        let mut h = [0u8; 16];
        aes.encrypt_block(&mut h);
        Aes128Gcm { aes, h }
    }

    /// Seal `plaintext` with a 96-bit nonce. The output is ciphertext followed by
    /// the 16-byte tag.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> alloc::vec::Vec<u8> {
        let mut counter = [0u8; 16];
        counter[..12].copy_from_slice(nonce);
        counter[15] = 1;
        let mut result = alloc::vec::Vec::with_capacity(plaintext.len() + 16);
        let mut block = [0u8; 16];
        let mut offset = 0usize;
        while offset < plaintext.len() {
            increment_counter(&mut counter);
            block = counter;
            self.aes.encrypt_block(&mut block);
            let take = (plaintext.len() - offset).min(16);
            for index in 0..take {
                result.push(plaintext[offset + index] ^ block[index]);
            }
            offset += take;
        }
        let mut tag = self.tag(nonce, aad, &result);
        result.extend_from_slice(&tag);
        tag.fill(0);
        result
    }

    /// Open `sealed` (ciphertext and tag). Returns `None` when the tag does not
    /// match; it never returns unauthenticated plaintext.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<alloc::vec::Vec<u8>> {
        if sealed.len() < 16 {
            return None;
        }
        let (ciphertext, tag) = sealed.split_at(sealed.len() - 16);
        let expected = self.tag(nonce, aad, ciphertext);
        if !constant_time_eq(&expected, tag) {
            return None;
        }
        let mut counter = [0u8; 16];
        counter[..12].copy_from_slice(nonce);
        counter[15] = 1;
        let mut result = alloc::vec::Vec::with_capacity(ciphertext.len());
        let mut block = [0u8; 16];
        let mut offset = 0usize;
        while offset < ciphertext.len() {
            increment_counter(&mut counter);
            block = counter;
            self.aes.encrypt_block(&mut block);
            let take = (ciphertext.len() - offset).min(16);
            for index in 0..take {
                result.push(ciphertext[offset + index] ^ block[index]);
            }
            offset += take;
        }
        Some(result)
    }

    fn tag(&self, nonce: &[u8; 12], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
        let mut ghash = [0u8; 16];
        for chunk in aad.chunks(16) {
            let mut block = [0u8; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            xor_into(&mut ghash, &block);
            ghash = ghash_mul(&ghash, &self.h);
        }
        for chunk in ciphertext.chunks(16) {
            let mut block = [0u8; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            xor_into(&mut ghash, &block);
            ghash = ghash_mul(&ghash, &self.h);
        }
        let mut lengths = [0u8; 16];
        lengths[..8].copy_from_slice(&((aad.len() as u64) * 8).to_be_bytes());
        lengths[8..].copy_from_slice(&((ciphertext.len() as u64) * 8).to_be_bytes());
        xor_into(&mut ghash, &lengths);
        ghash = ghash_mul(&ghash, &self.h);

        let mut counter = [0u8; 16];
        counter[..12].copy_from_slice(nonce);
        counter[15] = 1;
        let mut mask = counter;
        self.aes.encrypt_block(&mut mask);
        for index in 0..16 {
            mask[index] ^= ghash[index];
        }
        mask
    }
}

fn increment_counter(counter: &mut [u8; 16]) {
    for index in (12..16).rev() {
        counter[index] = counter[index].wrapping_add(1);
        if counter[index] != 0 {
            break;
        }
    }
}

fn xor_into(target: &mut [u8; 16], value: &[u8; 16]) {
    for index in 0..16 {
        target[index] ^= value[index];
    }
}

fn ghash_mul(x: &[u8; 16], h: &[u8; 16]) -> [u8; 16] {
    let mut z = [0u8; 16];
    let mut v = *h;
    for bit in 0..128 {
        let set = x[bit / 8] & (0x80 >> (bit % 8)) != 0;
        if set {
            xor_into(&mut z, &v);
        }
        let low = v[15] & 1;
        let mut carry = 0u8;
        for index in 0..16 {
            let next = v[index] & 1;
            v[index] = (v[index] >> 1) | (carry << 7);
            carry = next;
        }
        if low != 0 {
            v[0] ^= 0xe1;
        }
    }
    z
}

// ---------------------------------------------------------------------------
// ChaCha20-Poly1305 AEAD (RFC 8439).
// ---------------------------------------------------------------------------

fn chacha_quarter(state: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(16);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(12);
    state[a] = state[a].wrapping_add(state[b]);
    state[d] ^= state[a];
    state[d] = state[d].rotate_left(8);
    state[c] = state[c].wrapping_add(state[d]);
    state[b] ^= state[c];
    state[b] = state[b].rotate_left(7);
}

fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut initial = [0u32; 16];
    initial[0] = 0x6170_7865;
    initial[1] = 0x3320_646e;
    initial[2] = 0x7962_2d32;
    initial[3] = 0x6b20_6574;
    for index in 0..8 {
        let offset = index * 4;
        initial[4 + index] = u32::from_le_bytes([
            key[offset],
            key[offset + 1],
            key[offset + 2],
            key[offset + 3],
        ]);
    }
    initial[12] = counter;
    for index in 0..3 {
        let offset = index * 4;
        initial[13 + index] = u32::from_le_bytes([
            nonce[offset],
            nonce[offset + 1],
            nonce[offset + 2],
            nonce[offset + 3],
        ]);
    }
    let mut state = initial;
    for _ in 0..10 {
        chacha_quarter(&mut state, 0, 4, 8, 12);
        chacha_quarter(&mut state, 1, 5, 9, 13);
        chacha_quarter(&mut state, 2, 6, 10, 14);
        chacha_quarter(&mut state, 3, 7, 11, 15);
        chacha_quarter(&mut state, 0, 5, 10, 15);
        chacha_quarter(&mut state, 1, 6, 11, 12);
        chacha_quarter(&mut state, 2, 7, 8, 13);
        chacha_quarter(&mut state, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for index in 0..16 {
        let word = state[index].wrapping_add(initial[index]);
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn chacha20_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &[u8]) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec::Vec::with_capacity(data.len());
    let mut block_counter = counter;
    for chunk in data.chunks(64) {
        let block = chacha20_block(key, block_counter, nonce);
        block_counter = block_counter.wrapping_add(1);
        for (index, byte) in chunk.iter().enumerate() {
            out.push(byte ^ block[index]);
        }
    }
    out
}

fn poly1305_mac(one_time_key: &[u8; 32], data: &[u8]) -> [u8; 16] {
    fn load32(bytes: &[u8], offset: usize) -> u64 {
        let mut buf = [0u8; 4];
        for index in 0..4 {
            if offset + index < bytes.len() {
                buf[index] = bytes[offset + index];
            }
        }
        u32::from_le_bytes(buf) as u64
    }
    const MASK26: u64 = 0x3ff_ffff;
    let t0 = load32(one_time_key, 0);
    let t1 = load32(one_time_key, 4);
    let t2 = load32(one_time_key, 8);
    let t3 = load32(one_time_key, 12);
    let r0 = t0 & 0x3ff_ffff;
    let r1 = ((t0 >> 26) | (t1 << 6)) & 0x3ff_ff03;
    let r2 = ((t1 >> 20) | (t2 << 12)) & 0x3ff_c0ff;
    let r3 = ((t2 >> 14) | (t3 << 18)) & 0x3f0_3fff;
    let r4 = (t3 >> 8) & 0x00f_ffff;
    let s1 = r1 * 5;
    let s2 = r2 * 5;
    let s3 = r3 * 5;
    let s4 = r4 * 5;
    let mut h0 = 0u64;
    let mut h1 = 0u64;
    let mut h2 = 0u64;
    let mut h3 = 0u64;
    let mut h4 = 0u64;
    let mut offset = 0usize;
    while offset < data.len() {
        let remaining = data.len() - offset;
        let take = remaining.min(16);
        let block = &data[offset..offset + take];
        let hibit = if take == 16 { 1u64 << 24 } else { 0 };
        let d0 = load32(block, 0);
        let d1 = if take > 3 { load32(block, 3) >> 2 } else { 0 };
        let d2 = if take > 6 { load32(block, 6) >> 4 } else { 0 };
        let d3 = if take > 9 { load32(block, 9) >> 6 } else { 0 };
        let d4 = if take > 12 { load32(block, 12) >> 8 } else { 0 };
        h0 += d0 & MASK26;
        h1 += d1 & MASK26;
        h2 += d2 & MASK26;
        h3 += d3 & MASK26;
        h4 += d4 | hibit;
        let p0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let p1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let p2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let p3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let p4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        let mut carry = p0 >> 26;
        h0 = p0 & MASK26;
        let p1 = p1 + carry;
        carry = p1 >> 26;
        h1 = p1 & MASK26;
        let p2 = p2 + carry;
        carry = p2 >> 26;
        h2 = p2 & MASK26;
        let p3 = p3 + carry;
        carry = p3 >> 26;
        h3 = p3 & MASK26;
        let p4 = p4 + carry;
        carry = p4 >> 26;
        h4 = p4 & MASK26;
        h0 += carry * 5;
        carry = h0 >> 26;
        h0 &= MASK26;
        h1 += carry;
        offset += take;
    }
    let mut carry = h1 >> 26;
    h1 &= MASK26;
    h2 += carry;
    carry = h2 >> 26;
    h2 &= MASK26;
    h3 += carry;
    carry = h3 >> 26;
    h3 &= MASK26;
    h4 += carry;
    carry = h4 >> 26;
    h4 &= MASK26;
    h0 += carry * 5;
    carry = h0 >> 26;
    h0 &= MASK26;
    h1 += carry;

    let g0 = h0 + 5;
    carry = g0 >> 26;
    let g0 = g0 & MASK26;
    let g1 = h1 + carry;
    carry = g1 >> 26;
    let g1 = g1 & MASK26;
    let g2 = h2 + carry;
    carry = g2 >> 26;
    let g2 = g2 & MASK26;
    let g3 = h3 + carry;
    carry = g3 >> 26;
    let g3 = g3 & MASK26;
    let g4 = h4.wrapping_add(carry).wrapping_sub(1 << 26);
    let select = (g4 >> 63).wrapping_sub(1);
    let h0 = (h0 & !select) | (g0 & select);
    let h1 = (h1 & !select) | (g1 & select);
    let h2 = (h2 & !select) | (g2 & select);
    let h3 = (h3 & !select) | (g3 & select);
    let h4 = (h4 & !select) | (g4 & select);

    let f0 = (h0 | (h1 << 26)) as u32;
    let f1 = ((h1 >> 6) | (h2 << 20)) as u32;
    let f2 = ((h2 >> 12) | (h3 << 14)) as u32;
    let f3 = ((h3 >> 18) | (h4 << 8)) as u32;
    let pad0 = load32(one_time_key, 16) as u32;
    let pad1 = load32(one_time_key, 20) as u32;
    let pad2 = load32(one_time_key, 24) as u32;
    let pad3 = load32(one_time_key, 28) as u32;
    let mut out = [0u8; 16];
    let sum0 = f0 as u64 + pad0 as u64;
    out[0..4].copy_from_slice(&(sum0 as u32).to_le_bytes());
    let sum1 = f1 as u64 + pad1 as u64 + (sum0 >> 32);
    out[4..8].copy_from_slice(&(sum1 as u32).to_le_bytes());
    let sum2 = f2 as u64 + pad2 as u64 + (sum1 >> 32);
    out[8..12].copy_from_slice(&(sum2 as u32).to_le_bytes());
    let sum3 = f3 as u64 + pad3 as u64 + (sum2 >> 32);
    out[12..16].copy_from_slice(&(sum3 as u32).to_le_bytes());
    out
}

/// ChaCha20-Poly1305 AEAD (RFC 8439) with a 256-bit key and 96-bit nonce.
pub struct ChaCha20Poly1305 {
    key: [u8; 32],
}

impl ChaCha20Poly1305 {
    pub fn new(key: &[u8; 32]) -> Self {
        ChaCha20Poly1305 { key: *key }
    }

    /// Seal `plaintext`; the output is ciphertext followed by the 16-byte tag.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], plaintext: &[u8]) -> alloc::vec::Vec<u8> {
        let one_time = chacha20_block(&self.key, 0, nonce);
        let mut one_time_key = [0u8; 32];
        one_time_key.copy_from_slice(&one_time[..32]);
        let mut result = chacha20_xor(&self.key, 1, nonce, plaintext);
        let tag = self.tag(&one_time_key, aad, &result);
        result.extend_from_slice(&tag);
        result
    }

    /// Open `sealed` (ciphertext and tag). Returns `None` if the tag fails;
    /// unauthenticated plaintext is never returned.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], sealed: &[u8]) -> Option<alloc::vec::Vec<u8>> {
        if sealed.len() < 16 {
            return None;
        }
        let (ciphertext, tag) = sealed.split_at(sealed.len() - 16);
        let one_time = chacha20_block(&self.key, 0, nonce);
        let mut one_time_key = [0u8; 32];
        one_time_key.copy_from_slice(&one_time[..32]);
        let expected = self.tag(&one_time_key, aad, ciphertext);
        if !constant_time_eq(&expected, tag) {
            return None;
        }
        Some(chacha20_xor(&self.key, 1, nonce, ciphertext))
    }

    fn tag(&self, one_time_key: &[u8; 32], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
        let mut input = alloc::vec::Vec::with_capacity(aad.len() + 15 + ciphertext.len() + 15 + 16);
        input.extend_from_slice(aad);
        while input.len() % 16 != 0 {
            input.push(0);
        }
        input.extend_from_slice(ciphertext);
        while input.len() % 16 != 0 {
            input.push(0);
        }
        input.extend_from_slice(&(aad.len() as u64).to_le_bytes());
        input.extend_from_slice(&(ciphertext.len() as u64).to_le_bytes());
        poly1305_mac(one_time_key, &input)
    }
}

// ---------------------------------------------------------------------------
// X25519 (RFC 7748).
// ---------------------------------------------------------------------------

/// A field element modulo 2^255 - 19, in five 51-bit limbs.
type FieldElement = [u64; 5];

const LIMB_MASK: u64 = (1 << 51) - 1;

fn field_add(left: &FieldElement, right: &FieldElement) -> FieldElement {
    let mut out = [0u64; 5];
    for index in 0..5 {
        out[index] = left[index] + right[index];
    }
    field_carry(out)
}

fn field_sub(left: &FieldElement, right: &FieldElement) -> FieldElement {
    // Add 2p before subtracting so every limb stays positive.
    let mut out = [0u64; 5];
    out[0] = left[0] + 0xF_FFFF_FFFF_FFDA - right[0];
    for index in 1..5 {
        out[index] = left[index] + 0xF_FFFF_FFFF_FFFE - right[index];
    }
    field_carry(out)
}

fn field_carry(mut value: FieldElement) -> FieldElement {
    let mut carry = value[0] >> 51;
    value[0] &= LIMB_MASK;
    value[1] += carry;
    carry = value[1] >> 51;
    value[1] &= LIMB_MASK;
    value[2] += carry;
    carry = value[2] >> 51;
    value[2] &= LIMB_MASK;
    value[3] += carry;
    carry = value[3] >> 51;
    value[3] &= LIMB_MASK;
    value[4] += carry;
    carry = value[4] >> 51;
    value[4] &= LIMB_MASK;
    value[0] += carry * 19;
    carry = value[0] >> 51;
    value[0] &= LIMB_MASK;
    value[1] += carry;
    value
}

fn field_mul(left: &FieldElement, right: &FieldElement) -> FieldElement {
    let a = *left;
    let b = *right;
    let b0 = b[0] as u128;
    let b1 = b[1] as u128;
    let b2 = b[2] as u128;
    let b3 = b[3] as u128;
    let b4 = b[4] as u128;
    let a0 = a[0] as u128;
    let a1 = a[1] as u128;
    let a2 = a[2] as u128;
    let a3 = a[3] as u128;
    let a4 = a[4] as u128;

    let r0 = a0 * b0 + 19 * (a1 * b4 + a2 * b3 + a3 * b2 + a4 * b1);
    let r1 = a0 * b1 + a1 * b0 + 19 * (a2 * b4 + a3 * b3 + a4 * b2);
    let r2 = a0 * b2 + a1 * b1 + a2 * b0 + 19 * (a3 * b4 + a4 * b3);
    let r3 = a0 * b3 + a1 * b2 + a2 * b1 + a3 * b0 + 19 * (a4 * b4);
    let r4 = a0 * b4 + a1 * b3 + a2 * b2 + a3 * b1 + a4 * b0;

    let mut out = [0u64; 5];
    let mut carry = r0 >> 51;
    out[0] = (r0 & LIMB_MASK as u128) as u64;
    let r1 = r1 + carry;
    carry = r1 >> 51;
    out[1] = (r1 & LIMB_MASK as u128) as u64;
    let r2 = r2 + carry;
    carry = r2 >> 51;
    out[2] = (r2 & LIMB_MASK as u128) as u64;
    let r3 = r3 + carry;
    carry = r3 >> 51;
    out[3] = (r3 & LIMB_MASK as u128) as u64;
    let r4 = r4 + carry;
    carry = r4 >> 51;
    out[4] = (r4 & LIMB_MASK as u128) as u64;
    out[0] += (carry as u64) * 19;
    field_carry(out)
}

fn field_square(value: &FieldElement) -> FieldElement {
    field_mul(value, value)
}

fn field_mul_small(value: &FieldElement, small: u64) -> FieldElement {
    let mut out = [0u64; 5];
    let mut carry = 0u128;
    for index in 0..5 {
        let product = value[index] as u128 * small as u128 + carry;
        out[index] = (product & LIMB_MASK as u128) as u64;
        carry = product >> 51;
    }
    out[0] += (carry as u64) * 19;
    field_carry(out)
}

fn field_pow(base: &FieldElement, exponent: &[u8; 32]) -> FieldElement {
    let mut result: FieldElement = [1, 0, 0, 0, 0];
    let mut started = false;
    for byte in exponent.iter() {
        for bit in (0..8).rev() {
            if started {
                result = field_square(&result);
            }
            if (byte >> bit) & 1 != 0 {
                if started {
                    result = field_mul(&result, base);
                } else {
                    result = *base;
                    started = true;
                }
            }
        }
    }
    result
}

fn field_invert(value: &FieldElement) -> FieldElement {
    // p - 2 = 2^255 - 21.
    let mut exponent = [0xffu8; 32];
    exponent[0] = 0x7f;
    exponent[31] = 0xeb;
    field_pow(value, &exponent)
}

fn field_from_bytes(bytes: &[u8; 32]) -> FieldElement {
    let mut words = [0u64; 4];
    for (index, word) in words.iter_mut().enumerate() {
        *word = u64::from_le_bytes([
            bytes[index * 8],
            bytes[index * 8 + 1],
            bytes[index * 8 + 2],
            bytes[index * 8 + 3],
            bytes[index * 8 + 4],
            bytes[index * 8 + 5],
            bytes[index * 8 + 6],
            bytes[index * 8 + 7],
        ]);
    }
    let mut limbs = [0u64; 5];
    limbs[0] = words[0] & LIMB_MASK;
    limbs[1] = ((words[0] >> 51) | (words[1] << 13)) & LIMB_MASK;
    limbs[2] = ((words[1] >> 38) | (words[2] << 26)) & LIMB_MASK;
    limbs[3] = ((words[2] >> 25) | (words[3] << 39)) & LIMB_MASK;
    // The mask drops bit 255, as RFC 7748 requires.
    limbs[4] = (words[3] >> 12) & LIMB_MASK;
    field_carry(limbs)
}

fn field_to_bytes(value: &FieldElement) -> [u8; 32] {
    let mut reduced = field_carry(field_carry(*value));
    // The limbs are now below 2^51, so one conditional subtraction of p makes
    // the encoding canonical.
    let mut candidate = [0u64; 5];
    let mut borrow = 0i128;
    for index in 0..5 {
        let modulus = if index == 0 {
            (1i128 << 51) - 19
        } else {
            (1i128 << 51) - 1
        };
        let mut difference = reduced[index] as i128 - modulus - borrow;
        if difference < 0 {
            difference += 1i128 << 51;
            borrow = 1;
        } else {
            borrow = 0;
        }
        candidate[index] = difference as u64;
    }
    if borrow == 0 {
        reduced = candidate;
    }
    let mut out = [0u8; 32];
    for (index, limb) in reduced.iter().enumerate() {
        let mut bit = 0usize;
        while bit < 51 {
            if (limb >> bit) & 1 != 0 {
                let position = index * 51 + bit;
                out[position / 8] |= 1 << (position % 8);
            }
            bit += 1;
        }
    }
    out
}

fn field_cswap(swap: u64, left: &mut FieldElement, right: &mut FieldElement) {
    let mask = 0u64.wrapping_sub(swap);
    for index in 0..5 {
        let difference = (left[index] ^ right[index]) & mask;
        left[index] ^= difference;
        right[index] ^= difference;
    }
}

/// X25519(scalar, u). The scalar is clamped as RFC 7748 says.
pub fn x25519(scalar: &[u8; 32], point: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;

    let x1 = field_from_bytes(point);
    let mut x2: FieldElement = [1, 0, 0, 0, 0];
    let mut z2: FieldElement = [0, 0, 0, 0, 0];
    let mut x3 = x1;
    let mut z3: FieldElement = [1, 0, 0, 0, 0];
    let mut swap = 0u64;

    for bit in (0..255).rev() {
        let current = ((k[bit / 8] >> (bit % 8)) & 1) as u64;
        swap ^= current;
        field_cswap(swap, &mut x2, &mut x3);
        field_cswap(swap, &mut z2, &mut z3);
        swap = current;

        let a = field_add(&x2, &z2);
        let aa = field_square(&a);
        let b = field_sub(&x2, &z2);
        let bb = field_square(&b);
        let e = field_sub(&aa, &bb);
        let c = field_add(&x3, &z3);
        let d = field_sub(&x3, &z3);
        let da = field_mul(&d, &a);
        let cb = field_mul(&c, &b);
        x3 = field_square(&field_add(&da, &cb));
        z3 = field_mul(&x1, &field_square(&field_sub(&da, &cb)));
        x2 = field_mul(&aa, &bb);
        z2 = field_mul(&e, &field_add(&aa, &field_mul_small(&e, 121665)));
    }
    field_cswap(swap, &mut x2, &mut x3);
    field_cswap(swap, &mut z2, &mut z3);

    field_to_bytes(&field_mul(&x2, &field_invert(&z2)))
}

/// X25519 base point (u = 9).
pub const X25519_BASE: [u8; 32] = [
    9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
