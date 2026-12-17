//! HTTP content decompression: gzip and deflate on top of the DEFLATE decoder
//! in `image.rs`.

use super::image::{self, ImageError};
use alloc::vec::Vec;

pub const MAX_DECOMPRESSED: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecodeError {
    Unsupported,
    Malformed,
    TooLarge,
}

impl DecodeError {
    pub fn text(&self) -> &'static str {
        match self {
            DecodeError::Unsupported => "unsupported content encoding",
            DecodeError::Malformed => "malformed compressed body",
            DecodeError::TooLarge => "decompressed body is too large",
        }
    }
}

fn map_error(error: ImageError) -> DecodeError {
    match error {
        ImageError::TooLarge => DecodeError::TooLarge,
        ImageError::Truncated | ImageError::BadZlib | ImageError::Malformed => DecodeError::Malformed,
        _ => DecodeError::Malformed,
    }
}

/// Decode gzip (RFC 1952) with header flags, CRC-32 and ISIZE checks.
pub fn decode_gzip(data: &[u8], max_out: usize) -> Result<Vec<u8>, DecodeError> {
    if data.len() < 18 || data[0] != 0x1f || data[1] != 0x8b || data[2] != 8 {
        return Err(DecodeError::Malformed);
    }
    let flags = data[3];
    if flags & 0xe0 != 0 {
        return Err(DecodeError::Malformed);
    }
    let mut pos = 10usize;
    if flags & 0x04 != 0 {
        let xlen = *data.get(pos).ok_or(DecodeError::Malformed)? as usize
            | ((*data.get(pos + 1).ok_or(DecodeError::Malformed)? as usize) << 8);
        pos = pos.checked_add(2 + xlen).ok_or(DecodeError::Malformed)?;
        if pos > data.len() {
            return Err(DecodeError::Malformed);
        }
    }
    for bit in [0x08u8, 0x10u8] {
        if flags & bit != 0 {
            loop {
                let byte = *data.get(pos).ok_or(DecodeError::Malformed)?;
                pos += 1;
                if byte == 0 {
                    break;
                }
            }
        }
    }
    if flags & 0x02 != 0 {
        pos = pos.checked_add(2).ok_or(DecodeError::Malformed)?;
        if pos > data.len() {
            return Err(DecodeError::Malformed);
        }
    }
    if pos >= data.len() {
        return Err(DecodeError::Malformed);
    }
    let limit = max_out.min(MAX_DECOMPRESSED);
    let out = image::inflate_raw(&data[pos..], limit).map_err(map_error)?;
    // Locate the trailer from the end; raw inflate accepts trailing bytes.
    if data.len() < 8 {
        return Err(DecodeError::Malformed);
    }
    let trailer = &data[data.len() - 8..];
    let expected_crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
    let expected_size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
    if image::crc32(&out) != expected_crc || (out.len() as u32) != expected_size {
        return Err(DecodeError::Malformed);
    }
    Ok(out)
}

/// Decode `Content-Encoding: deflate`. Accepts both zlib-wrapped (the standard)
/// and raw DEFLATE, which some servers send.
pub fn decode_deflate(data: &[u8], max_out: usize) -> Result<Vec<u8>, DecodeError> {
    let limit = max_out.min(MAX_DECOMPRESSED);
    match image::inflate_zlib(data, limit) {
        Ok(out) => Ok(out),
        Err(_) => image::inflate_raw(data, limit).map_err(map_error),
    }
}

/// Decode a comma-separated `Content-Encoding` value in reverse application
/// order. `identity` and empty tokens are ignored.
pub fn decode_content_encoding(
    body: &[u8],
    encoding: &str,
    max_out: usize,
) -> Result<Vec<u8>, DecodeError> {
    let mut out = body.to_vec();
    let tokens: alloc::vec::Vec<&str> = encoding
        .split(',')
        .map(|part| part.trim())
        .filter(|part| !part.is_empty())
        .collect();
    for token in tokens.iter().rev() {
        match token.to_ascii_lowercase().as_str() {
            "identity" => {}
            "gzip" | "x-gzip" => out = decode_gzip(&out, max_out)?,
            "deflate" => out = decode_deflate(&out, max_out)?,
            _ => return Err(DecodeError::Unsupported),
        }
    }
    Ok(out)
}
