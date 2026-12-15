//! Minimal zlib wrapper with stored DEFLATE blocks.
//!
//! Git stores loose objects as zlib streams. The kernel has no zlib crate and we
//! add none: a stream of uncompressed (`BTYPE=00`) DEFLATE blocks plus a header
//! and Adler-32 checksum is a valid zlib stream that real Git inflates. Reading
//! accepts the same stored-block form and rejects compressed blocks cleanly.

use crate::GitError;
use alloc::vec::Vec;

const MAX_OBJECT_BYTES: usize = 4 * 1024 * 1024;

pub fn compress_stored(data: &[u8]) -> Vec<u8> {
    // CMF=0x78 (deflate, 32 KiB window), FLG=0x01 (checksum, no dict).
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.push(0x78);
    out.push(0x01);
    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    } else {
        let mut chunks = data.chunks(65535).peekable();
        while let Some(chunk) = chunks.next() {
            let last = chunks.peek().is_none();
            out.push(if last { 0x01 } else { 0x00 });
            let length = chunk.len() as u16;
            out.extend_from_slice(&length.to_le_bytes());
            out.extend_from_slice(&(!length).to_le_bytes());
            out.extend_from_slice(chunk);
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

pub fn decompress_stored(data: &[u8]) -> Result<Vec<u8>, GitError> {
    if data.len() < 6 {
        return Err(GitError::InvalidObject);
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0F != 8 || (cmf >> 4) > 7 || ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return Err(GitError::InvalidObject);
    }
    if flg & 0x20 != 0 {
        return Err(GitError::InvalidObject);
    }
    let mut pos = 2usize;
    let end = data.len() - 4;
    let mut out = Vec::new();
    loop {
        if pos >= end {
            return Err(GitError::InvalidObject);
        }
        let header = data[pos];
        pos += 1;
        if header & 0x06 != 0 {
            return Err(GitError::InvalidObject);
        }
        if pos + 4 > end {
            return Err(GitError::InvalidObject);
        }
        let length = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        let complement = u16::from_le_bytes([data[pos + 2], data[pos + 3]]);
        pos += 4;
        if complement != !(length as u16) {
            return Err(GitError::InvalidObject);
        }
        if pos + length > end {
            return Err(GitError::InvalidObject);
        }
        if out.len() + length > MAX_OBJECT_BYTES {
            return Err(GitError::InvalidObject);
        }
        out.extend_from_slice(&data[pos..pos + length]);
        pos += length;
        if header & 0x01 != 0 {
            break;
        }
    }
    if pos != end {
        return Err(GitError::InvalidObject);
    }
    let stored = u32::from_be_bytes([data[end], data[end + 1], data[end + 2], data[end + 3]]);
    if stored != adler32(&out) {
        return Err(GitError::InvalidObject);
    }
    Ok(out)
}

pub fn adler32(data: &[u8]) -> u32 {
    let mut a = 1u32;
    let mut b = 0u32;
    for byte in data {
        a = (a + *byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}
