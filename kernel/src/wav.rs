//! ANGEL WAV — RIFF/WAVE header parsing for the audio player.
//!
//! The player accepts uncompressed PCM only: one or two channels, 8 or 16 bits
//! per sample, and a sample rate the AC'97 codec can run. Everything else is
//! rejected with a sentence a user can read, never with noise on the speaker.
//!
//! The parser is pure: it reads a byte slice and returns a borrowed view of the
//! sample data. It touches no device, allocates nothing and is therefore shared
//! with the host test in `tests/audio_host.rs`.
//!
//! WAVE files in the wild do not always list `fmt ` before `data`. Chunk order
//! is therefore irrelevant here: the whole chunk list is walked, and the two
//! chunks the player needs are collected wherever they appear.

/// Lowest sample rate the player accepts, in Hz.
pub const MIN_RATE: u32 = 8_000;
/// Highest sample rate the player accepts, in Hz.
pub const MAX_RATE: u32 = 48_000;
/// WAVE format tag 1: linear PCM without a compressed encoder.
pub const FORMAT_PCM: u16 = 1;

const RIFF_HEADER: usize = 12;
const CHUNK_HEADER: usize = 8;

/// Errors are static strings because the player shows them verbatim and the
/// kernel has no error allocation path.
pub const ERR_RIFF: &str = "not a RIFF file";
pub const ERR_WAVE: &str = "not a WAVE file";
pub const ERR_SHORT: &str = "file ends inside the header";
pub const ERR_CHUNK: &str = "chunk runs past the end of the file";
pub const ERR_NO_FMT: &str = "no fmt chunk";
pub const ERR_NO_DATA: &str = "no data chunk";
pub const ERR_ENCODING: &str = "not linear PCM";
pub const ERR_CHANNELS: &str = "channel count is not 1 or 2";
pub const ERR_BITS: &str = "sample width is not 8 or 16 bit";
pub const ERR_RATE: &str = "sample rate outside 8 kHz to 48 kHz";
pub const ERR_ALIGN: &str = "block alignment does not match the format";
pub const ERR_EMPTY: &str = "data chunk is empty";

/// The three numbers the player needs from the `fmt ` chunk.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Format {
    pub channels: u8,
    pub bits: u8,
    pub rate: u32,
}

impl Format {
    pub const fn frame_bytes(self) -> usize {
        self.channels as usize * (self.bits as usize / 8)
    }

    pub const fn bytes_per_second(self) -> usize {
        self.rate as usize * self.frame_bytes()
    }

    /// Samples per channel for a byte count, rounded down to whole frames.
    pub const fn frames(self, bytes: usize) -> usize {
        let frame = self.frame_bytes();
        if frame == 0 {
            0
        } else {
            bytes / frame
        }
    }
}

/// A validated view of one WAVE file.
#[derive(Clone, Copy, Debug)]
pub struct Wav<'a> {
    pub format: Format,
    /// Sample bytes only; the RIFF container is not included.
    pub data: &'a [u8],
    /// Byte offset of the first sample inside the file, for diagnostics.
    pub data_offset: usize,
}

impl Wav<'_> {
    pub fn frame_count(&self) -> usize {
        self.format.frames(self.data.len())
    }

    pub fn duration_ms(&self) -> u32 {
        let rate = self.format.rate.max(1) as u64;
        ((self.frame_count() as u64 * 1000) / rate) as u32
    }
}

fn read_u16(bytes: &[u8], at: usize) -> u32 {
    bytes[at] as u32 | ((bytes[at + 1] as u32) << 8)
}

fn read_u32(bytes: &[u8], at: usize) -> u32 {
    (bytes[at] as u32)
        | ((bytes[at + 1] as u32) << 8)
        | ((bytes[at + 2] as u32) << 16)
        | ((bytes[at + 3] as u32) << 24)
}

/// Parse a WAVE file. `Err` carries a sentence for the player's error line.
pub fn parse(bytes: &[u8]) -> Result<Wav<'_>, &'static str> {
    if bytes.len() < RIFF_HEADER {
        return Err(ERR_SHORT);
    }
    if &bytes[0..4] != b"RIFF" {
        return Err(ERR_RIFF);
    }
    if &bytes[8..12] != b"WAVE" {
        return Err(ERR_WAVE);
    }
    // A RIFF size field that lies is common in streaming dumps; the chunk walk
    // below is bounded by the real buffer length instead.
    let mut format: Option<Format> = None;
    let mut data: Option<(usize, usize)> = None;
    let mut offset = RIFF_HEADER;
    while offset + CHUNK_HEADER <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = read_u32(bytes, offset + 4) as usize;
        let body = offset + CHUNK_HEADER;
        if body + size > bytes.len() {
            return Err(ERR_CHUNK);
        }
        if id == b"fmt " {
            if size < 16 {
                return Err(ERR_NO_FMT);
            }
            let tag = read_u16(bytes, body) as u16;
            if tag != FORMAT_PCM {
                return Err(ERR_ENCODING);
            }
            let channels = read_u16(bytes, body + 2) as u8;
            if channels != 1 && channels != 2 {
                return Err(ERR_CHANNELS);
            }
            let rate = read_u32(bytes, body + 4);
            if rate < MIN_RATE || rate > MAX_RATE {
                return Err(ERR_RATE);
            }
            let block_align = read_u16(bytes, body + 12) as u16;
            let bits = read_u16(bytes, body + 14) as u8;
            if bits != 8 && bits != 16 {
                return Err(ERR_BITS);
            }
            let frame = channels as u16 * (bits as u16 / 8);
            // A zero block align is tolerated: some encoders leave it unset.
            if block_align != 0 && block_align != frame {
                return Err(ERR_ALIGN);
            }
            format = Some(Format { channels, bits, rate });
        } else if id == b"data" {
            if data.is_none() {
                data = Some((body, size));
            }
        }
        // Chunks are word aligned: an odd size is followed by one pad byte.
        offset = body + size + (size & 1);
    }
    let Some(format) = format else {
        return Err(ERR_NO_FMT);
    };
    let Some((start, size)) = data else {
        return Err(ERR_NO_DATA);
    };
    if size == 0 {
        return Err(ERR_EMPTY);
    }
    let usable = size - size % format.frame_bytes();
    Ok(Wav {
        format,
        data: &bytes[start..start + usable],
        data_offset: start,
    })
}
