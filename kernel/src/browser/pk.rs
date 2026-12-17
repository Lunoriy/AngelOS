//! Public-key signature verification for X.509 chains and TLS CertificateVerify.
//!
//! Supported keys:
//! - RSA (PKCS#1 v1.5 with SHA-256/384/512, RSA-PSS with SHA-256 and MGF1)
//! - ECDSA P-256 and P-384 (SHA-256/384/512, DER signatures)
//! - Ed25519
//!
//! Every parser is strict: trailing bytes, negative integers, out-of-range
//! integers, weak RSA keys and malformed points are refused. No signing code is
//! here, and no verification path returns "probably".

use super::crypto::constant_time_eq;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hash {
    Sha256,
    Sha384,
    Sha512,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublicKey {
    Rsa { modulus: Vec<u8>, exponent: u32 },
    EcP256 { x: [u8; 32], y: [u8; 32] },
    EcP384 { x: [u8; 48], y: [u8; 48] },
    Ed25519([u8; 32]),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    Unsupported,
    BadKey,
    BadSignature,
    MalformedSignature,
}

impl Error {
    pub fn text(&self) -> &'static str {
        match self {
            Error::Unsupported => "the certificate uses a key or signature algorithm this build does not support",
            Error::BadKey => "the public key is malformed or too weak",
            Error::BadSignature => "the signature does not verify",
            Error::MalformedSignature => "the signature or digest encoding is malformed",
        }
    }
}

// ---------------------------------------------------------------------------
// SHA-384 and SHA-512 (FIPS 180-4), used by RSA and ECDSA signatures.
// ---------------------------------------------------------------------------

const SHA512_K: [u64; 80] = [
    0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
    0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
    0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
    0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
    0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
    0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
    0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
    0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
    0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
    0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
    0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
    0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
    0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
    0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
];

const SHA512_IV: [u64; 8] = [
    0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
    0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
];
const SHA384_IV: [u64; 8] = [
    0xcbbb9d5dc1059ed8, 0x629a292a367cd507, 0x9159015a3070dd17, 0x152fecd8f70e5939,
    0x67332667ffc00b31, 0x8eb44a8768581511, 0xdb0c2e0d64f98fa7, 0x47b5481dbefa4fa4,
];

fn sha512_compress(state: &mut [u64; 8], block: &[u8; 128]) {
    let mut w = [0u64; 80];
    for index in 0..16 {
        let o = index * 8;
        w[index] = u64::from_be_bytes([
            block[o], block[o + 1], block[o + 2], block[o + 3],
            block[o + 4], block[o + 5], block[o + 6], block[o + 7],
        ]);
    }
    for index in 16..80 {
        let s0 = w[index - 15].rotate_right(1)
            ^ w[index - 15].rotate_right(8)
            ^ (w[index - 15] >> 7);
        let s1 = w[index - 2].rotate_right(19)
            ^ w[index - 2].rotate_right(61)
            ^ (w[index - 2] >> 6);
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
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(h);
}

fn sha512_family(data: &[u8], iv: [u64; 8], out_len: usize) -> Vec<u8> {
    let mut state = iv;
    let mut chunks = data.chunks_exact(128);
    for chunk in &mut chunks {
        let mut block = [0u8; 128];
        block.copy_from_slice(chunk);
        sha512_compress(&mut state, &block);
    }
    let rest = chunks.remainder();
    let mut block = [0u8; 128];
    block[..rest.len()].copy_from_slice(rest);
    block[rest.len()] = 0x80;
    if rest.len() >= 112 {
        sha512_compress(&mut state, &block);
        block = [0u8; 128];
    }
    let bits = (data.len() as u128).wrapping_mul(8);
    block[112..128].copy_from_slice(&bits.to_be_bytes());
    sha512_compress(&mut state, &block);
    let mut all = [0u8; 64];
    for (index, word) in state.iter().enumerate() {
        all[index * 8..index * 8 + 8].copy_from_slice(&word.to_be_bytes());
    }
    all[..out_len].to_vec()
}

pub fn sha384(data: &[u8]) -> Vec<u8> {
    sha512_family(data, SHA384_IV, 48)
}

pub fn sha512(data: &[u8]) -> Vec<u8> {
    sha512_family(data, SHA512_IV, 64)
}

fn digest(hash: Hash, data: &[u8]) -> Vec<u8> {
    match hash {
        Hash::Sha256 => super::crypto::sha256(data).to_vec(),
        Hash::Sha384 => sha384(data),
        Hash::Sha512 => sha512(data),
    }
}

// ---------------------------------------------------------------------------
// RSA (PKCS#1 v1.5 and PSS), with Montgomery modular exponentiation.
// ---------------------------------------------------------------------------

const RSA_MIN_BITS: usize = 2048;
const RSA_MAX_BYTES: usize = 512;

fn limbs_from_be(bytes: &[u8]) -> Vec<u64> {
    let mut limbs = Vec::with_capacity((bytes.len() + 7) / 8);
    let mut index = bytes.len();
    while index > 0 {
        let start = index.saturating_sub(8);
        let mut value = 0u64;
        for &byte in &bytes[start..index] {
            value = (value << 8) | byte as u64;
        }
        limbs.push(value);
        index = start;
    }
    if limbs.is_empty() {
        limbs.push(0);
    }
    limbs
}

fn limbs_to_be(limbs: &[u64], length: usize) -> Vec<u8> {
    let mut out = vec![0u8; length];
    for position in 0..length {
        let limb = limbs.get(position / 8).copied().unwrap_or(0);
        out[length - 1 - position] = (limb >> ((position % 8) * 8)) as u8;
    }
    out
}

fn strip_leading_zero(bytes: &[u8]) -> &[u8] {
    let mut index = 0;
    while index + 1 < bytes.len() && bytes[index] == 0 {
        index += 1;
    }
    &bytes[index..]
}

fn bit_length(bytes: &[u8]) -> usize {
    let bytes = strip_leading_zero(bytes);
    if bytes.is_empty() || (bytes.len() == 1 && bytes[0] == 0) {
        return 0;
    }
    (bytes.len() - 1) * 8 + (8 - bytes[0].leading_zeros() as usize)
}

fn cmp_limbs(a: &[u64], b: &[u64]) -> i8 {
    let len = a.len().max(b.len());
    for index in (0..len).rev() {
        let av = a.get(index).copied().unwrap_or(0);
        let bv = b.get(index).copied().unwrap_or(0);
        if av > bv {
            return 1;
        }
        if av < bv {
            return -1;
        }
    }
    0
}

fn sub_assign(a: &mut [u64], b: &[u64]) {
    let mut borrow = 0u64;
    for index in 0..a.len() {
        let bv = b.get(index).copied().unwrap_or(0);
        let (value, borrow1) = a[index].overflowing_sub(bv);
        let (value, borrow2) = value.overflowing_sub(borrow);
        a[index] = value;
        borrow = borrow1 as u64 + borrow2 as u64;
    }
}

fn double_mod(a: &mut [u64], n: &[u64]) {
    let mut carry = 0u64;
    for limb in a.iter_mut() {
        let next = *limb >> 63;
        *limb = (*limb << 1) | carry;
        carry = next;
    }
    if carry != 0 || cmp_limbs(a, n) >= 0 {
        sub_assign(a, n);
    }
}

struct Montgomery {
    n: Vec<u64>,
    n0inv: u64,
    r_mod_n: Vec<u64>,
    r2_mod_n: Vec<u64>,
    out_len: usize,
}

impl Montgomery {
    fn new(modulus_be: &[u8]) -> Self {
        let out_len = modulus_be.len();
        let n = limbs_from_be(modulus_be);
        let n0 = n[0];
        let mut inverse = 1u64;
        for _ in 0..6 {
            inverse = inverse.wrapping_mul(2u64.wrapping_sub(n0.wrapping_mul(inverse)));
        }
        let n0inv = inverse.wrapping_neg();
        let mut one = vec![0u64; n.len()];
        one[0] = 1;
        for _ in 0..n.len() * 64 {
            double_mod(&mut one, &n);
        }
        let r_mod_n = one;
        let mut r2 = r_mod_n.clone();
        for _ in 0..n.len() * 64 {
            double_mod(&mut r2, &n);
        }
        Montgomery {
            n,
            n0inv,
            r_mod_n,
            r2_mod_n: r2,
            out_len,
        }
    }

    fn mul(&self, a: &[u64], b: &[u64]) -> Vec<u64> {
        let l = self.n.len();
        let mut t = vec![0u64; 2 * l + 4];
        for i in 0..l {
            let av = a.get(i).copied().unwrap_or(0);
            let mut carry = 0u128;
            for j in 0..l {
                let bv = b.get(j).copied().unwrap_or(0);
                let sum = t[i + j] as u128 + av as u128 * bv as u128 + carry;
                t[i + j] = sum as u64;
                carry = sum >> 64;
            }
            let mut k = i + l;
            while carry != 0 && k < t.len() {
                let sum = t[k] as u128 + carry;
                t[k] = sum as u64;
                carry = sum >> 64;
                k += 1;
            }
        }
        for i in 0..l {
            let m = t[i].wrapping_mul(self.n0inv);
            let mut carry = 0u128;
            for j in 0..l {
                let sum = t[i + j] as u128 + m as u128 * self.n[j] as u128 + carry;
                t[i + j] = sum as u64;
                carry = sum >> 64;
            }
            let mut k = i + l;
            while carry != 0 && k < t.len() {
                let sum = t[k] as u128 + carry;
                t[k] = sum as u64;
                carry = sum >> 64;
                k += 1;
            }
        }
        let extra = t[2 * l];
        let mut result = t[l..2 * l].to_vec();
        if extra != 0 || cmp_limbs(&result, &self.n) >= 0 {
            sub_assign(&mut result, &self.n);
        }
        result
    }

    fn to_mont(&self, value: &[u64]) -> Vec<u64> {
        self.mul(value, &self.r2_mod_n)
    }

    fn from_mont(&self, value: &[u64]) -> Vec<u64> {
        let mut one = vec![0u64; self.n.len()];
        one[0] = 1;
        self.mul(value, &one)
    }

    fn pow(&self, base_be: &[u8], exponent: u32) -> Option<Vec<u8>> {
        let mut base = limbs_from_be(base_be);
        base.resize(self.n.len(), 0);
        if cmp_limbs(&base, &self.n) >= 0 {
            return None;
        }
        let base_mont = self.to_mont(&base);
        let mut result = self.r_mod_n.clone();
        let mut started = false;
        for shift in (0..32).rev() {
            let bit = (exponent >> shift) & 1;
            if !started && bit == 0 {
                continue;
            }
            started = true;
            result = self.mul(&result, &result);
            if bit == 1 {
                result = self.mul(&result, &base_mont);
            }
        }
        let out = self.from_mont(&result);
        Some(limbs_to_be(&out, self.out_len))
    }
}

fn rsa_from_be(modulus_be: &[u8], exponent_be: &[u8]) -> Result<PublicKey, Error> {
    let modulus = strip_leading_zero(modulus_be).to_vec();
    if modulus.len() < RSA_MIN_BITS / 8 || modulus.len() > RSA_MAX_BYTES {
        return Err(Error::BadKey);
    }
    let bits = bit_length(&modulus);
    if bits < RSA_MIN_BITS || bits > RSA_MAX_BYTES * 8 || modulus.last().copied().unwrap_or(0) & 1 == 0
    {
        return Err(Error::BadKey);
    }
    let exponent_bytes = strip_leading_zero(exponent_be);
    if exponent_bytes.is_empty() || exponent_bytes.len() > 4 {
        return Err(Error::BadKey);
    }
    let mut exponent = 0u32;
    for &byte in exponent_bytes {
        exponent = (exponent << 8) | byte as u32;
    }
    if exponent < 3 || exponent & 1 == 0 {
        return Err(Error::BadKey);
    }
    Ok(PublicKey::Rsa { modulus, exponent })
}

fn rsa_public(key: &PublicKey, signature: &[u8]) -> Result<Vec<u8>, Error> {
    let PublicKey::Rsa { modulus, exponent } = key else {
        return Err(Error::Unsupported);
    };
    if signature.len() != modulus.len() {
        return Err(Error::BadSignature);
    }
    let mont = Montgomery::new(modulus);
    mont.pow(signature, *exponent).ok_or(Error::BadSignature)
}

fn digest_info_prefix(hash: Hash) -> (&'static [u8], usize) {
    match hash {
        Hash::Sha256 => (
            &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
                0x02, 0x01, 0x05, 0x00, 0x04, 0x20,
            ],
            32,
        ),
        Hash::Sha384 => (
            &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
                0x02, 0x02, 0x05, 0x00, 0x04, 0x30,
            ],
            48,
        ),
        Hash::Sha512 => (
            &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04,
                0x02, 0x03, 0x05, 0x00, 0x04, 0x40,
            ],
            64,
        ),
    }
}

fn verify_pkcs1(key: &PublicKey, hash: Hash, message: &[u8], signature: &[u8]) -> bool {
    let Ok(em) = rsa_public(key, signature) else {
        return false;
    };
    let (prefix, digest_len) = digest_info_prefix(hash);
    let tail_len = prefix.len() + digest_len;
    if em.len() < tail_len + 11 || em[0] != 0 || em[1] != 1 {
        return false;
    }
    let separator = em.len() - tail_len - 1;
    if separator < 10 || em[separator] != 0 {
        return false;
    }
    if !em[2..separator].iter().all(|byte| *byte == 0xff) {
        return false;
    }
    let mut expected = Vec::with_capacity(tail_len);
    expected.extend_from_slice(prefix);
    expected.extend_from_slice(&digest(hash, message));
    constant_time_eq(&em[separator + 1..], &expected)
}

fn mgf1(hash: Hash, seed: &[u8], length: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(length);
    let mut counter = 0u32;
    while out.len() < length {
        let mut input = Vec::with_capacity(seed.len() + 4);
        input.extend_from_slice(seed);
        input.extend_from_slice(&counter.to_be_bytes());
        let block = digest(hash, &input);
        let take = (length - out.len()).min(block.len());
        out.extend_from_slice(&block[..take]);
        counter = counter.wrapping_add(1);
    }
    out
}

fn verify_pss(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
    salt_len: Option<usize>,
) -> bool {
    let PublicKey::Rsa { modulus, .. } = key else {
        return false;
    };
    let Ok(em_full) = rsa_public(key, signature) else {
        return false;
    };
    let mod_bits = bit_length(modulus);
    if mod_bits < RSA_MIN_BITS {
        return false;
    }
    let em_bits = mod_bits - 1;
    let em_len = (em_bits + 7) / 8;
    let em: &[u8] = if em_full.len() == em_len {
        &em_full
    } else if em_full.len() > em_len {
        if em_full[..em_full.len() - em_len].iter().any(|b| *b != 0) {
            return false;
        }
        &em_full[em_full.len() - em_len..]
    } else {
        return false;
    };
    let h_len = digest(hash, b"").len();
    if em_len < h_len * 2 + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let top_bits = 8 * em_len - em_bits;
    if top_bits > 0 && (em[0] >> (8 - top_bits)) != 0 {
        return false;
    }
    let db_len = em_len - h_len - 1;
    let masked_db = &em[..db_len];
    let h = &em[db_len..db_len + h_len];
    let mask = mgf1(hash, h, db_len);
    let mut db = vec![0u8; db_len];
    for index in 0..db_len {
        db[index] = masked_db[index] ^ mask[index];
    }
    if top_bits > 0 {
        db[0] &= 0xff >> top_bits;
    }
    let Some(separator) = db.iter().position(|byte| *byte != 0) else {
        return false;
    };
    if db[separator] != 0x01 {
        return false;
    }
    let salt = &db[separator + 1..];
    if let Some(expected) = salt_len {
        if salt.len() != expected {
            return false;
        }
    }
    let m_hash = digest(hash, message);
    let mut input = Vec::with_capacity(8 + m_hash.len() + salt.len());
    input.extend_from_slice(&[0u8; 8]);
    input.extend_from_slice(&m_hash);
    input.extend_from_slice(salt);
    let h2 = digest(hash, &input);
    constant_time_eq(h, &h2)
}

// ---------------------------------------------------------------------------
// ECDSA P-256 (FIPS 186-4, Jacobian coordinates).
// ---------------------------------------------------------------------------

type U256 = [u64; 4];
const ZERO256: U256 = [0, 0, 0, 0];
const ONE256: U256 = [1, 0, 0, 0];

// p = 2^256 - 2^224 + 2^192 + 2^96 - 1
const P256: U256 = [
    0xffff_ffff_ffff_ffff,
    0x0000_0000_ffff_ffff,
    0x0000_0000_0000_0000,
    0xffff_ffff_0000_0001,
];
const P256_MINUS_2: U256 = [
    0xffff_ffff_ffff_fffd,
    0x0000_0000_ffff_ffff,
    0x0000_0000_0000_0000,
    0xffff_ffff_0000_0001,
];
// n = FFFFFFFF00000000FFFFFFFFFFFFFFFFBCE6FAADA7179E84F3B9CAC2FC632551
const N256: U256 = [
    0xf3b9_cac2_fc63_2551,
    0xbce6_faad_a717_9e84,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_0000_0000,
];
const N256_MINUS_2: U256 = [
    0xf3b9_cac2_fc63_254f,
    0xbce6_faad_a717_9e84,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_0000_0000,
];
const B256: U256 = [
    0x3bce_3c3e_27d2_604b,
    0x651d_06b0_cc53_b0f6,
    0xb3eb_bd55_7698_86bc,
    0x5ac6_35d8_aa3a_93e7,
];
const GX256: U256 = [
    0xf4a1_3945_d898_c296,
    0x7703_7d81_2deb_33a0,
    0xf8bc_e6e5_63a4_40f2,
    0x6b17_d1f2_e12c_4247,
];
const GY256: U256 = [
    0xcbb6_4068_37bf_51f5,
    0x2bce_3357_6b31_5ece,
    0x8ee7_eb4a_7c0f_9e16,
    0x4fe3_42e2_fe1a_7f9b,
];

fn u256_from_be(bytes: &[u8; 32]) -> U256 {
    [
        u64::from_be_bytes(bytes[24..32].try_into().unwrap()),
        u64::from_be_bytes(bytes[16..24].try_into().unwrap()),
        u64::from_be_bytes(bytes[8..16].try_into().unwrap()),
        u64::from_be_bytes(bytes[0..8].try_into().unwrap()),
    ]
}

fn u256_to_be(value: U256) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[0..8].copy_from_slice(&value[3].to_be_bytes());
    out[8..16].copy_from_slice(&value[2].to_be_bytes());
    out[16..24].copy_from_slice(&value[1].to_be_bytes());
    out[24..32].copy_from_slice(&value[0].to_be_bytes());
    out
}

fn cmp256(a: U256, b: U256) -> i8 {
    for index in (0..4).rev() {
        if a[index] > b[index] {
            return 1;
        }
        if a[index] < b[index] {
            return -1;
        }
    }
    0
}

fn add256(a: U256, b: U256) -> (U256, bool) {
    let mut out = [0u64; 4];
    let mut carry = 0u128;
    for index in 0..4 {
        let sum = a[index] as u128 + b[index] as u128 + carry;
        out[index] = sum as u64;
        carry = sum >> 64;
    }
    (out, carry != 0)
}

fn sub256(a: U256, b: U256) -> (U256, bool) {
    let mut out = [0u64; 4];
    let mut borrow = 0u64;
    for index in 0..4 {
        let (value, b1) = a[index].overflowing_sub(b[index]);
        let (value, b2) = value.overflowing_sub(borrow);
        out[index] = value;
        borrow = b1 as u64 + b2 as u64;
    }
    (out, borrow != 0)
}

fn add_mod(a: U256, b: U256, modulus: U256) -> U256 {
    let (sum, carry) = add256(a, b);
    if carry || cmp256(sum, modulus) >= 0 {
        sub256(sum, modulus).0
    } else {
        sum
    }
}

fn sub_mod(a: U256, b: U256, modulus: U256) -> U256 {
    let (difference, borrow) = sub256(a, b);
    if borrow {
        add256(difference, modulus).0
    } else {
        difference
    }
}

fn mul_wide(a: U256, b: U256) -> [u64; 8] {
    let mut out = [0u64; 8];
    for i in 0..4 {
        let mut carry = 0u128;
        for j in 0..4 {
            let sum = out[i + j] as u128 + a[i] as u128 * b[j] as u128 + carry;
            out[i + j] = sum as u64;
            carry = sum >> 64;
        }
        let mut k = i + 4;
        while carry != 0 && k < 8 {
            let sum = out[k] as u128 + carry;
            out[k] = sum as u64;
            carry = sum >> 64;
            k += 1;
        }
    }
    out
}

fn rem_wide(wide: &[u64; 8], modulus: U256) -> U256 {
    let mut rem = ZERO256;
    for bit in (0..512).rev() {
        let carry = rem[3] >> 63;
        rem[3] = (rem[3] << 1) | (rem[2] >> 63);
        rem[2] = (rem[2] << 1) | (rem[1] >> 63);
        rem[1] = (rem[1] << 1) | (rem[0] >> 63);
        rem[0] <<= 1;
        rem[0] |= (wide[bit / 64] >> (bit % 64)) & 1;
        if carry != 0 || cmp256(rem, modulus) >= 0 {
            rem = sub256(rem, modulus).0;
        }
    }
    rem
}

fn mul_mod(a: U256, b: U256, modulus: U256) -> U256 {
    rem_wide(&mul_wide(a, b), modulus)
}

fn pow_mod(base: U256, exponent: U256, modulus: U256) -> U256 {
    let mut result = ONE256;
    for bit in (0..256).rev() {
        result = mul_mod(result, result, modulus);
        if (exponent[bit / 64] >> (bit % 64)) & 1 != 0 {
            result = mul_mod(result, base, modulus);
        }
    }
    result
}

fn fe_add(a: U256, b: U256) -> U256 {
    add_mod(a, b, P256)
}
fn fe_sub(a: U256, b: U256) -> U256 {
    sub_mod(a, b, P256)
}
fn fe_mul(a: U256, b: U256) -> U256 {
    mul_mod(a, b, P256)
}
fn fe_sq(a: U256) -> U256 {
    fe_mul(a, a)
}
fn fe_inv(a: U256) -> U256 {
    pow_mod(a, P256_MINUS_2, P256)
}

fn double256(value: U256) -> U256 {
    fe_add(value, value)
}

fn p256_on_curve(x: U256, y: U256) -> bool {
    if cmp256(x, P256) >= 0 || cmp256(y, P256) >= 0 {
        return false;
    }
    let left = fe_sq(y);
    let x2 = fe_sq(x);
    let x3 = fe_mul(x2, x);
    let three_x = fe_add(double256(x), x);
    let rhs = fe_add(fe_sub(x3, three_x), B256);
    left == rhs
}

#[derive(Clone, Copy)]
struct Jacobian {
    x: U256,
    y: U256,
    z: U256,
}

impl Jacobian {
    const INFINITY: Jacobian = Jacobian {
        x: ZERO256,
        y: ZERO256,
        z: ZERO256,
    };

    fn point(x: U256, y: U256) -> Self {
        Jacobian { x, y, z: ONE256 }
    }

    fn is_infinity(&self) -> bool {
        self.z == ZERO256
    }

    fn double(self) -> Self {
        if self.is_infinity() || self.y == ZERO256 {
            return Jacobian::INFINITY;
        }
        let z2 = fe_sq(self.z);
        let y2 = fe_sq(self.y);
        let y4 = fe_sq(y2);
        let xy2 = fe_mul(self.x, y2);
        let s = double256(double256(xy2));
        // a = -3: M = 3 * (X - Z^2) * (X + Z^2)
        let m = fe_mul(fe_sub(self.x, z2), fe_add(self.x, z2));
        let m = fe_add(double256(m), m);
        let x3 = fe_sub(fe_sq(m), double256(s));
        let eight_y4 = double256(double256(double256(y4)));
        let y3 = fe_sub(fe_mul(m, fe_sub(s, x3)), eight_y4);
        let z3 = double256(fe_mul(self.y, self.z));
        Jacobian {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn add(self, other: Self) -> Self {
        if self.is_infinity() {
            return other;
        }
        if other.is_infinity() {
            return self;
        }
        let z1z1 = fe_sq(self.z);
        let z2z2 = fe_sq(other.z);
        let u1 = fe_mul(self.x, z2z2);
        let u2 = fe_mul(other.x, z1z1);
        let s1 = fe_mul(self.y, fe_mul(other.z, z2z2));
        let s2 = fe_mul(other.y, fe_mul(self.z, z1z1));
        if u1 == u2 {
            if s1 == s2 {
                return self.double();
            }
            return Jacobian::INFINITY;
        }
        let h = fe_sub(u2, u1);
        let i = fe_sq(double256(h));
        let j = fe_mul(h, i);
        let r = double256(fe_sub(s2, s1));
        let v = fe_mul(u1, i);
        let x3 = fe_sub(fe_sub(fe_sq(r), j), double256(v));
        let y3 = fe_sub(fe_mul(r, fe_sub(v, x3)), double256(fe_mul(s1, j)));
        let z3 = fe_mul(
            fe_sub(fe_sub(fe_sq(fe_add(self.z, other.z)), z1z1), z2z2),
            h,
        );
        Jacobian {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn scalar_mul(self, scalar: U256) -> Self {
        let mut result = Jacobian::INFINITY;
        let mut addend = self;
        for bit in 0..256 {
            if (scalar[bit / 64] >> (bit % 64)) & 1 != 0 {
                result = result.add(addend);
            }
            addend = addend.double();
        }
        result
    }
}

fn parse_ecdsa_der(signature: &[u8]) -> Option<(U256, U256)> {
    fn length(input: &[u8]) -> Option<(usize, &[u8])> {
        let &first = input.first()?;
        if first < 0x80 {
            return Some((first as usize, &input[1..]));
        }
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 2 || input.len() < 1 + count {
            return None;
        }
        if input[1] == 0 {
            return None;
        }
        let mut value = 0usize;
        for &byte in &input[1..1 + count] {
            value = (value << 8) | byte as usize;
        }
        if value < 0x80 {
            return None;
        }
        Some((value, &input[1 + count..]))
    }
    fn integer(input: &[u8]) -> Option<(U256, &[u8])> {
        if input.first() != Some(&0x02) {
            return None;
        }
        let (len, rest) = length(&input[1..])?;
        if len == 0 || rest.len() < len {
            return None;
        }
        let raw = &rest[..len];
        if raw[0] & 0x80 != 0 {
            return None;
        }
        let mut value = raw;
        while value.len() > 1 && value[0] == 0 {
            value = &value[1..];
        }
        if value.len() > 32 {
            return None;
        }
        let mut padded = [0u8; 32];
        padded[32 - value.len()..].copy_from_slice(value);
        Some((u256_from_be(&padded), &rest[len..]))
    }
    if signature.first() != Some(&0x30) {
        return None;
    }
    let (len, rest) = length(&signature[1..])?;
    if rest.len() != len {
        return None;
    }
    let (r, rest) = integer(rest)?;
    let (s, rest) = integer(rest)?;
    if !rest.is_empty() {
        return None;
    }
    Some((r, s))
}

fn verify_ecdsa_p256_digest(
    x: &[u8; 32],
    y: &[u8; 32],
    hash: Hash,
    message: &[u8],
    signature: &[u8],
) -> bool {
    let public = u256_from_be(x);
    let public_y = u256_from_be(y);
    if !p256_on_curve(public, public_y) {
        return false;
    }
    let Some((r, s)) = parse_ecdsa_der(signature) else {
        return false;
    };
    if r == ZERO256 || s == ZERO256 || cmp256(r, N256) >= 0 || cmp256(s, N256) >= 0 {
        return false;
    }
    let digest_bytes = digest(hash, message);
    let mut z_bytes = [0u8; 32];
    z_bytes.copy_from_slice(&digest_bytes[..32]);
    let z = u256_from_be(&z_bytes);
    let z = if cmp256(z, N256) >= 0 {
        sub256(z, N256).0
    } else {
        z
    };
    let w = pow_mod(s, N256_MINUS_2, N256);
    let u1 = mul_mod(z, w, N256);
    let u2 = mul_mod(r, w, N256);
    let g = Jacobian::point(GX256, GY256);
    let q = Jacobian::point(public, public_y);
    let sum = g.scalar_mul(u1).add(q.scalar_mul(u2));
    if sum.is_infinity() {
        return false;
    }
    let z_inv = fe_inv(sum.z);
    let z_inv2 = fe_sq(z_inv);
    let affine_x = fe_mul(sum.x, z_inv2);
    let x_mod_n = if cmp256(affine_x, N256) >= 0 {
        sub256(affine_x, N256).0
    } else {
        affine_x
    };
    x_mod_n == r
}

fn verify_ecdsa_p256(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
) -> bool {
    let PublicKey::EcP256 { x, y } = key else {
        return false;
    };
    verify_ecdsa_p256_digest(x, y, hash, message, signature)
}

// ---------------------------------------------------------------------------
// ECDSA P-384 (FIPS 186-4, Jacobian coordinates).
// ---------------------------------------------------------------------------

type U384 = [u64; 6];
const ZERO384: U384 = [0, 0, 0, 0, 0, 0];
const ONE384: U384 = [1, 0, 0, 0, 0, 0];

// p = 2^384 - 2^128 - 2^96 + 2^32 - 1
const P384: U384 = [
    0x0000_0000_ffff_ffff,
    0xffff_ffff_0000_0000,
    0xffff_ffff_ffff_fffe,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
];
const P384_MINUS_2: U384 = [
    0x0000_0000_ffff_fffd,
    0xffff_ffff_0000_0000,
    0xffff_ffff_ffff_fffe,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
];
// n = FFFFFFFF...C7634D81F4372DDF581A0DB248B0A77AECEC196ACCC52973
const N384: U384 = [
    0xecec_196a_ccc5_2973,
    0x581a_0db2_48b0_a77a,
    0xc763_4d81_f437_2ddf,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
];
const N384_MINUS_2: U384 = [
    0xecec_196a_ccc5_2971,
    0x581a_0db2_48b0_a77a,
    0xc763_4d81_f437_2ddf,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
    0xffff_ffff_ffff_ffff,
];
const B384: U384 = [
    0x2a85_c8ed_d3ec_2aef,
    0xc656_398d_8a2e_d19d,
    0x0314_088f_5013_875a,
    0x181d_9c6e_fe81_4112,
    0x988e_056b_e3f8_2d19,
    0xb331_2fa7_e23e_e7e4,
];
const GX384: U384 = [
    0x3a54_5e38_7276_0ab7,
    0x5502_f25d_bf55_296c,
    0x59f7_41e0_8254_2a38,
    0x6e1d_3b62_8ba7_9b98,
    0x8eb1_c71e_f320_ad74,
    0xaa87_ca22_be8b_0537,
];
const GY384: U384 = [
    0x7a43_1d7c_90ea_0e5f,
    0x0a60_b1ce_1d7e_819d,
    0xe9da_3113_b5f0_b8c0,
    0xf8f4_1dbd_289a_147c,
    0x5d9e_98bf_9292_dc29,
    0x3617_de4a_9626_2c6f,
];

fn u384_from_be(bytes: &[u8; 48]) -> U384 {
    let mut limbs = [0u64; 6];
    for index in 0..6 {
        let offset = 48 - (index + 1) * 8;
        limbs[index] = u64::from_be_bytes(bytes[offset..offset + 8].try_into().unwrap());
    }
    limbs
}

fn u384_to_be(value: U384) -> [u8; 48] {
    let mut out = [0u8; 48];
    for index in 0..6 {
        let offset = 48 - (index + 1) * 8;
        out[offset..offset + 8].copy_from_slice(&value[index].to_be_bytes());
    }
    out
}

fn cmp384(a: U384, b: U384) -> i8 {
    for index in (0..6).rev() {
        if a[index] > b[index] {
            return 1;
        }
        if a[index] < b[index] {
            return -1;
        }
    }
    0
}

fn add384(a: U384, b: U384) -> (U384, bool) {
    let mut out = [0u64; 6];
    let mut carry = 0u128;
    for index in 0..6 {
        let sum = a[index] as u128 + b[index] as u128 + carry;
        out[index] = sum as u64;
        carry = sum >> 64;
    }
    (out, carry != 0)
}

fn sub384(a: U384, b: U384) -> (U384, bool) {
    let mut out = [0u64; 6];
    let mut borrow = 0u64;
    for index in 0..6 {
        let (value, b1) = a[index].overflowing_sub(b[index]);
        let (value, b2) = value.overflowing_sub(borrow);
        out[index] = value;
        borrow = b1 as u64 + b2 as u64;
    }
    (out, borrow != 0)
}

fn add_mod384(a: U384, b: U384, modulus: U384) -> U384 {
    let (sum, carry) = add384(a, b);
    if carry || cmp384(sum, modulus) >= 0 {
        sub384(sum, modulus).0
    } else {
        sum
    }
}

fn sub_mod384(a: U384, b: U384, modulus: U384) -> U384 {
    let (difference, borrow) = sub384(a, b);
    if borrow {
        add384(difference, modulus).0
    } else {
        difference
    }
}

fn mul_wide384(a: U384, b: U384) -> [u64; 12] {
    let mut out = [0u64; 12];
    for i in 0..6 {
        let mut carry = 0u128;
        for j in 0..6 {
            let sum = out[i + j] as u128 + a[i] as u128 * b[j] as u128 + carry;
            out[i + j] = sum as u64;
            carry = sum >> 64;
        }
        let mut k = i + 6;
        while carry != 0 && k < 12 {
            let sum = out[k] as u128 + carry;
            out[k] = sum as u64;
            carry = sum >> 64;
            k += 1;
        }
    }
    out
}

fn rem_wide384(wide: &[u64; 12], modulus: U384) -> U384 {
    let mut rem = ZERO384;
    for bit in (0..768).rev() {
        let carry = rem[5] >> 63;
        rem[5] = (rem[5] << 1) | (rem[4] >> 63);
        rem[4] = (rem[4] << 1) | (rem[3] >> 63);
        rem[3] = (rem[3] << 1) | (rem[2] >> 63);
        rem[2] = (rem[2] << 1) | (rem[1] >> 63);
        rem[1] = (rem[1] << 1) | (rem[0] >> 63);
        rem[0] <<= 1;
        rem[0] |= (wide[bit / 64] >> (bit % 64)) & 1;
        if carry != 0 || cmp384(rem, modulus) >= 0 {
            rem = sub384(rem, modulus).0;
        }
    }
    rem
}

fn mul_mod384(a: U384, b: U384, modulus: U384) -> U384 {
    rem_wide384(&mul_wide384(a, b), modulus)
}

fn pow_mod384(base: U384, exponent: U384, modulus: U384) -> U384 {
    let mut result = ONE384;
    for bit in (0..384).rev() {
        result = mul_mod384(result, result, modulus);
        if (exponent[bit / 64] >> (bit % 64)) & 1 != 0 {
            result = mul_mod384(result, base, modulus);
        }
    }
    result
}

fn fe384_add(a: U384, b: U384) -> U384 {
    add_mod384(a, b, P384)
}
fn fe384_sub(a: U384, b: U384) -> U384 {
    sub_mod384(a, b, P384)
}
fn fe384_mul(a: U384, b: U384) -> U384 {
    mul_mod384(a, b, P384)
}
fn fe384_sq(a: U384) -> U384 {
    fe384_mul(a, a)
}
fn fe384_inv(a: U384) -> U384 {
    pow_mod384(a, P384_MINUS_2, P384)
}

fn double384(value: U384) -> U384 {
    fe384_add(value, value)
}

fn p384_on_curve(x: U384, y: U384) -> bool {
    if cmp384(x, P384) >= 0 || cmp384(y, P384) >= 0 {
        return false;
    }
    let left = fe384_sq(y);
    let x2 = fe384_sq(x);
    let x3 = fe384_mul(x2, x);
    let three_x = fe384_add(double384(x), x);
    let rhs = fe384_add(fe384_sub(x3, three_x), B384);
    left == rhs
}

#[derive(Clone, Copy)]
struct Jacobian384 {
    x: U384,
    y: U384,
    z: U384,
}

impl Jacobian384 {
    const INFINITY: Jacobian384 = Jacobian384 {
        x: ZERO384,
        y: ZERO384,
        z: ZERO384,
    };

    fn point(x: U384, y: U384) -> Self {
        Jacobian384 { x, y, z: ONE384 }
    }

    fn is_infinity(&self) -> bool {
        self.z == ZERO384
    }

    fn double(self) -> Self {
        if self.is_infinity() || self.y == ZERO384 {
            return Jacobian384::INFINITY;
        }
        let z2 = fe384_sq(self.z);
        let y2 = fe384_sq(self.y);
        let y4 = fe384_sq(y2);
        let xy2 = fe384_mul(self.x, y2);
        let s = double384(double384(xy2));
        let m = fe384_mul(fe384_sub(self.x, z2), fe384_add(self.x, z2));
        let m = fe384_add(double384(m), m);
        let x3 = fe384_sub(fe384_sq(m), double384(s));
        let eight_y4 = double384(double384(double384(y4)));
        let y3 = fe384_sub(fe384_mul(m, fe384_sub(s, x3)), eight_y4);
        let z3 = double384(fe384_mul(self.y, self.z));
        Jacobian384 {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn add(self, other: Self) -> Self {
        if self.is_infinity() {
            return other;
        }
        if other.is_infinity() {
            return self;
        }
        let z1z1 = fe384_sq(self.z);
        let z2z2 = fe384_sq(other.z);
        let u1 = fe384_mul(self.x, z2z2);
        let u2 = fe384_mul(other.x, z1z1);
        let s1 = fe384_mul(self.y, fe384_mul(other.z, z2z2));
        let s2 = fe384_mul(other.y, fe384_mul(self.z, z1z1));
        if u1 == u2 {
            if s1 == s2 {
                return self.double();
            }
            return Jacobian384::INFINITY;
        }
        let h = fe384_sub(u2, u1);
        let i = fe384_sq(double384(h));
        let j = fe384_mul(h, i);
        let r = double384(fe384_sub(s2, s1));
        let v = fe384_mul(u1, i);
        let x3 = fe384_sub(fe384_sub(fe384_sq(r), j), double384(v));
        let y3 = fe384_sub(
            fe384_mul(r, fe384_sub(v, x3)),
            double384(fe384_mul(s1, j)),
        );
        let z3 = fe384_mul(
            fe384_sub(fe384_sub(fe384_sq(fe384_add(self.z, other.z)), z1z1), z2z2),
            h,
        );
        Jacobian384 {
            x: x3,
            y: y3,
            z: z3,
        }
    }

    fn scalar_mul(self, scalar: U384) -> Self {
        let mut result = Jacobian384::INFINITY;
        let mut addend = self;
        for bit in 0..384 {
            if (scalar[bit / 64] >> (bit % 64)) & 1 != 0 {
                result = result.add(addend);
            }
            addend = addend.double();
        }
        result
    }
}

fn parse_ecdsa_der_p384(signature: &[u8]) -> Option<(U384, U384)> {
    fn length(input: &[u8]) -> Option<(usize, &[u8])> {
        let &first = input.first()?;
        if first < 0x80 {
            return Some((first as usize, &input[1..]));
        }
        let count = (first & 0x7f) as usize;
        if count == 0 || count > 2 || input.len() < 1 + count {
            return None;
        }
        if input[1] == 0 {
            return None;
        }
        let mut value = 0usize;
        for &byte in &input[1..1 + count] {
            value = (value << 8) | byte as usize;
        }
        if value < 0x80 {
            return None;
        }
        Some((value, &input[1 + count..]))
    }
    fn integer(input: &[u8]) -> Option<(U384, &[u8])> {
        if input.first() != Some(&0x02) {
            return None;
        }
        let (len, rest) = length(&input[1..])?;
        if len == 0 || rest.len() < len {
            return None;
        }
        let raw = &rest[..len];
        if raw[0] & 0x80 != 0 {
            return None;
        }
        let mut value = raw;
        while value.len() > 1 && value[0] == 0 {
            value = &value[1..];
        }
        if value.len() > 48 {
            return None;
        }
        let mut padded = [0u8; 48];
        padded[48 - value.len()..].copy_from_slice(value);
        Some((u384_from_be(&padded), &rest[len..]))
    }
    if signature.first() != Some(&0x30) {
        return None;
    }
    let (len, rest) = length(&signature[1..])?;
    if rest.len() != len {
        return None;
    }
    let (r, rest) = integer(rest)?;
    let (s, rest) = integer(rest)?;
    if !rest.is_empty() {
        return None;
    }
    Some((r, s))
}

fn verify_ecdsa_p384_digest(
    x: &[u8; 48],
    y: &[u8; 48],
    hash: Hash,
    message: &[u8],
    signature: &[u8],
) -> bool {
    let public = u384_from_be(x);
    let public_y = u384_from_be(y);
    if !p384_on_curve(public, public_y) {
        return false;
    }
    let Some((r, s)) = parse_ecdsa_der_p384(signature) else {
        return false;
    };
    if r == ZERO384 || s == ZERO384 || cmp384(r, N384) >= 0 || cmp384(s, N384) >= 0 {
        return false;
    }
    let digest_bytes = digest(hash, message);
    let mut z_bytes = [0u8; 48];
    let take = digest_bytes.len().min(48);
    z_bytes[..take].copy_from_slice(&digest_bytes[..take]);
    let z = u384_from_be(&z_bytes);
    let z = if cmp384(z, N384) >= 0 {
        sub384(z, N384).0
    } else {
        z
    };
    let w = pow_mod384(s, N384_MINUS_2, N384);
    let u1 = mul_mod384(z, w, N384);
    let u2 = mul_mod384(r, w, N384);
    let g = Jacobian384::point(GX384, GY384);
    let q = Jacobian384::point(public, public_y);
    let sum = g.scalar_mul(u1).add(q.scalar_mul(u2));
    if sum.is_infinity() {
        return false;
    }
    let z_inv = fe384_inv(sum.z);
    let z_inv2 = fe384_sq(z_inv);
    let affine_x = fe384_mul(sum.x, z_inv2);
    let x_mod_n = if cmp384(affine_x, N384) >= 0 {
        sub384(affine_x, N384).0
    } else {
        affine_x
    };
    x_mod_n == r
}

fn verify_ecdsa_p384(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
) -> bool {
    let PublicKey::EcP384 { x, y } = key else {
        return false;
    };
    verify_ecdsa_p384_digest(x, y, hash, message, signature)
}

// ---------------------------------------------------------------------------
// SPKI helpers and TLS signature schemes.
// ---------------------------------------------------------------------------

pub fn rsa_from_parts(modulus_be: &[u8], exponent_be: &[u8]) -> Result<PublicKey, Error> {
    rsa_from_be(modulus_be, exponent_be)
}

pub fn p256_from_point(point: &[u8]) -> Result<PublicKey, Error> {
    if point.len() != 65 || point[0] != 0x04 {
        return Err(Error::BadKey);
    }
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    x.copy_from_slice(&point[1..33]);
    y.copy_from_slice(&point[33..65]);
    let xi = u256_from_be(&x);
    let yi = u256_from_be(&y);
    if !p256_on_curve(xi, yi) {
        return Err(Error::BadKey);
    }
    Ok(PublicKey::EcP256 { x, y })
}

pub fn p384_from_point(point: &[u8]) -> Result<PublicKey, Error> {
    if point.len() != 97 || point[0] != 0x04 {
        return Err(Error::BadKey);
    }
    let mut x = [0u8; 48];
    let mut y = [0u8; 48];
    x.copy_from_slice(&point[1..49]);
    y.copy_from_slice(&point[49..97]);
    let xi = u384_from_be(&x);
    let yi = u384_from_be(&y);
    if !p384_on_curve(xi, yi) {
        return Err(Error::BadKey);
    }
    Ok(PublicKey::EcP384 { x, y })
}

fn p256_scalar(bytes: &[u8; 32]) -> Result<U256, Error> {
    let scalar = u256_from_be(bytes);
    if scalar == ZERO256 || cmp256(scalar, N256) >= 0 {
        return Err(Error::BadKey);
    }
    Ok(scalar)
}

fn p256_affine(point: Jacobian) -> Result<(U256, U256), Error> {
    if point.is_infinity() {
        return Err(Error::BadKey);
    }
    let z_inv = fe_inv(point.z);
    let z_inv2 = fe_sq(z_inv);
    let x = fe_mul(point.x, z_inv2);
    let y = fe_mul(point.y, fe_mul(z_inv2, z_inv));
    Ok((x, y))
}

/// Derive a P-256 ECDH scalar and uncompressed public point from 32 bytes of
/// caller entropy. The scalar comes from SHA-256(seed || domain || counter),
/// reduced into 1..n-1; X25519 uses the same seed under a different domain.
pub fn p256_keypair_from_seed(seed: &[u8; 32]) -> Result<([u8; 32], [u8; 65]), Error> {
    let domain = b"AngelOS P-256 ECDH v1";
    for counter in 0u8..16 {
        let mut input = Vec::with_capacity(seed.len() + domain.len() + 1);
        input.extend_from_slice(seed);
        input.extend_from_slice(domain);
        input.push(counter);
        let digest = super::crypto::sha256(&input);
        let mut scalar = u256_from_be(&digest);
        if cmp256(scalar, N256) >= 0 {
            scalar = sub256(scalar, N256).0;
        }
        if scalar == ZERO256 {
            continue;
        }
        let point = Jacobian::point(GX256, GY256).scalar_mul(scalar);
        let (x, y) = p256_affine(point)?;
        let scalar_bytes = u256_to_be(scalar);
        let mut public = [0u8; 65];
        public[0] = 0x04;
        public[1..33].copy_from_slice(&u256_to_be(x));
        public[33..65].copy_from_slice(&u256_to_be(y));
        return Ok((scalar_bytes, public));
    }
    Err(Error::BadKey)
}

/// P-256 ECDH shared secret: the x-coordinate of `scalar * peer_point`.
/// `peer_point` must be an uncompressed point on P-256.
pub fn p256_ecdh(scalar: &[u8; 32], peer_point: &[u8]) -> Result<[u8; 32], Error> {
    let d = p256_scalar(scalar)?;
    if peer_point.len() != 65 || peer_point[0] != 0x04 {
        return Err(Error::BadKey);
    }
    let mut x = [0u8; 32];
    let mut y = [0u8; 32];
    x.copy_from_slice(&peer_point[1..33]);
    y.copy_from_slice(&peer_point[33..65]);
    let px = u256_from_be(&x);
    let py = u256_from_be(&y);
    if !p256_on_curve(px, py) {
        return Err(Error::BadKey);
    }
    let point = Jacobian::point(px, py).scalar_mul(d);
    let (shared_x, _) = p256_affine(point)?;
    Ok(u256_to_be(shared_x))
}

pub fn ed25519_from_bytes(key: &[u8]) -> Result<PublicKey, Error> {
    let key: [u8; 32] = key.try_into().map_err(|_| Error::BadKey)?;
    Ok(PublicKey::Ed25519(key))
}

/// Verify a CertificateVerify signature for one of the TLS 1.3 schemes the
/// ClientHello offers. Only the returned boolean matters: any failure refuses.
pub fn verify_tls(key: &PublicKey, scheme: u16, message: &[u8], signature: &[u8]) -> bool {
    match (scheme, key) {
        (0x0807, PublicKey::Ed25519(public)) => {
            let Ok(sig) = <&[u8; 64]>::try_from(signature) else {
                return false;
            };
            crate::pkg_sig::ed25519_verify(public, message, sig)
        }
        (0x0403, PublicKey::EcP256 { .. }) => {
            verify_ecdsa_p256(key, Hash::Sha256, message, signature)
        }
        (0x0503, PublicKey::EcP384 { .. }) => {
            verify_ecdsa_p384(key, Hash::Sha384, message, signature)
        }
        (0x0804, PublicKey::Rsa { .. }) => verify_pss(key, Hash::Sha256, message, signature, Some(32)),
        (0x0805, PublicKey::Rsa { .. }) => verify_pss(key, Hash::Sha384, message, signature, Some(48)),
        (0x0806, PublicKey::Rsa { .. }) => verify_pss(key, Hash::Sha512, message, signature, Some(64)),
        _ => false,
    }
}

/// Verify an X.509 certificate or certificate-signing signature.
pub fn verify_x509_rsa_pkcs1(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
) -> bool {
    match key {
        PublicKey::Rsa { .. } => verify_pkcs1(key, hash, message, signature),
        _ => false,
    }
}

pub fn verify_x509_ecdsa(key: &PublicKey, hash: Hash, message: &[u8], signature: &[u8]) -> bool {
    match key {
        PublicKey::EcP256 { .. } => verify_ecdsa_p256(key, hash, message, signature),
        PublicKey::EcP384 { .. } => verify_ecdsa_p384(key, hash, message, signature),
        _ => false,
    }
}

pub fn verify_x509_ed25519(key: &PublicKey, message: &[u8], signature: &[u8]) -> bool {
    match key {
        PublicKey::Ed25519(public) => {
            let Ok(sig) = <&[u8; 64]>::try_from(signature) else {
                return false;
            };
            crate::pkg_sig::ed25519_verify(public, message, sig)
        }
        _ => false,
    }
}

pub fn verify_x509_pss(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
    salt_len: Option<usize>,
) -> bool {
    match key {
        PublicKey::Rsa { .. } => verify_pss(key, hash, message, signature, salt_len),
        _ => false,
    }
}

/// Signer helper for host tests only? No: verification code only. This raw
/// PSS entry point is used by tests and by the X.509 validator with explicit
/// salt lengths.
pub fn verify_pss_raw(
    key: &PublicKey,
    hash: Hash,
    message: &[u8],
    signature: &[u8],
    salt_len: Option<usize>,
) -> bool {
    verify_pss(key, hash, message, signature, salt_len)
}

pub fn verify_pkcs1_raw(key: &PublicKey, hash: Hash, message: &[u8], signature: &[u8]) -> bool {
    verify_pkcs1(key, hash, message, signature)
}
