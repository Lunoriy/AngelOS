//! ANGEL AUDIO WAV — RIFF/WAVE parser and 44.1 kHz to 48 kHz PCM source.
//!
//! The parser accepts uncompressed 16-bit PCM as mono or stereo at 44.1 kHz,
//! the broadcast WAV format the shell `play` command advertises. The source
//! converts frames to the controller's 48 kHz stereo stream with linear
//! interpolation and no floating point, one ring fragment at a time.

use super::wave::{FRAGMENT_BYTES, FRAGMENT_FRAMES, FRAGMENTS, FRAME_BYTES, RING_BYTES, SAMPLE_RATE};

pub const WAV_RATE: u32 = 44_100;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WavInfo {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub data_offset: usize,
    pub data_len: usize,
    pub frames: u64,
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parse the RIFF header, find the `fmt ` and `data` chunks and validate that
/// they describe 16-bit PCM at 44.1 kHz with one or two channels.
pub fn parse(bytes: &[u8]) -> Result<WavInfo, &'static str> {
    if bytes.len() < 12 {
        return Err("file is too small for a WAV header");
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file");
    }
    let mut format: Option<(u16, u16, u32, u16)> = None;
    let mut data: Option<(usize, usize)> = None;
    let mut offset = 12usize;
    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32_at(bytes, offset + 4).unwrap_or(0) as usize;
        let body = offset + 8;
        let end = body.checked_add(size).ok_or("chunk size overflows")?;
        if end > bytes.len() {
            // Some writers leave the data size at 0 or past EOF; only the data
            // chunk can legitimately run to the end of the file.
            if id == b"data" && body <= bytes.len() {
                if format.is_none() {
                    return Err("data chunk appears before fmt chunk");
                }
                data = Some((body, bytes.len() - body));
                break;
            }
            return Err("chunk extends past end of file");
        }
        if id == b"fmt " {
            if size < 16 {
                return Err("fmt chunk is too small");
            }
            let audio_format = u16_at(bytes, body).ok_or("truncated fmt chunk")?;
            let channels = u16_at(bytes, body + 2).ok_or("truncated fmt chunk")?;
            let sample_rate = u32_at(bytes, body + 4).ok_or("truncated fmt chunk")?;
            let bits = u16_at(bytes, body + 14).ok_or("truncated fmt chunk")?;
            format = Some((audio_format, channels, sample_rate, bits));
        } else if id == b"data" {
            if format.is_none() {
                return Err("data chunk appears before fmt chunk");
            }
            data = Some((body, size));
            break;
        }
        offset = end + (size & 1);
    }
    let (audio_format, channels, sample_rate, bits) =
        format.ok_or("missing fmt chunk")?;
    if audio_format != 1 {
        return Err("unsupported WAV encoding (need PCM)");
    }
    if bits != 16 {
        return Err("unsupported WAV sample size (need 16-bit)");
    }
    if channels != 1 && channels != 2 {
        return Err("unsupported channel count (need mono or stereo)");
    }
    if sample_rate != WAV_RATE {
        return Err("unsupported sample rate (need 44100 Hz)");
    }
    let (data_offset, data_len) = data.ok_or("missing data chunk")?;
    let frame_bytes = channels as usize * 2;
    let data_len = data_len - data_len % frame_bytes;
    if data_len == 0 {
        return Err("WAV has no audio frames");
    }
    Ok(WavInfo {
        sample_rate,
        channels,
        bits,
        data_offset,
        data_len,
        frames: (data_len / frame_bytes) as u64,
    })
}

/// Number of 48 kHz stereo frames produced from `source_frames` at 44.1 kHz.
pub fn output_frames(source_frames: u64) -> u64 {
    (source_frames * SAMPLE_RATE as u64 + WAV_RATE as u64 / 2) / WAV_RATE as u64
}

fn sample_at(data: &[u8], frame: usize, channels: usize, channel: usize) -> i32 {
    let offset = frame * channels * 2 + channel * 2;
    if offset + 2 > data.len() {
        return 0;
    }
    i16::from_le_bytes([data[offset], data[offset + 1]]) as i32
}

/// Fixed-point source position: the high 32 bits are the frame index and the
/// low 32 bits the fraction, stepped by 44.1/48 on every output frame.
const STEP: u64 = ((WAV_RATE as u64) << 32) / SAMPLE_RATE as u64;

#[derive(Clone, Copy)]
pub struct PcmSource<'a> {
    data: &'a [u8],
    channels: usize,
    source_frames: u64,
    total_frames: u64,
    generated_frames: u64,
    position: u64,
}

impl<'a> PcmSource<'a> {
    pub fn new(bytes: &'a [u8], info: &WavInfo) -> Result<Self, &'static str> {
        let end = info
            .data_offset
            .checked_add(info.data_len)
            .ok_or("WAV data range overflows")?;
        let data = bytes.get(info.data_offset..end).ok_or("WAV data is truncated")?;
        let total_frames = output_frames(info.frames).max(1);
        Ok(Self {
            data,
            channels: info.channels as usize,
            source_frames: info.frames,
            total_frames,
            generated_frames: 0,
            position: 0,
        })
    }

    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    pub fn generated_frames(&self) -> u64 {
        self.generated_frames
    }

    fn interpolate(&self, channel: usize) -> i32 {
        let frame = (self.position >> 32) as usize;
        if frame >= self.source_frames as usize {
            return 0;
        }
        let fraction = ((self.position >> 16) & 0xFFFF) as i32;
        let first = sample_at(self.data, frame, self.channels, channel);
        let second = if frame + 1 < self.source_frames as usize {
            sample_at(self.data, frame + 1, self.channels, channel)
        } else {
            first
        };
        first + (((second - first) * fraction) >> 16)
    }

    /// Fill one fragment of the 48 kHz stereo ring. Frames after the converted
    /// audio are silent; the frame counter still advances.
    pub fn fill_fragment(&mut self, ring: &mut [u8], fragment: usize) -> usize {
        if fragment >= FRAGMENTS || ring.len() < RING_BYTES {
            return 0;
        }
        let base = fragment * FRAGMENT_BYTES;
        let end = base + FRAGMENT_BYTES;
        let mut offset = base;
        while offset + FRAME_BYTES <= end {
            let (left, right) = if self.generated_frames < self.total_frames {
                let left = self.interpolate(0);
                let right = if self.channels == 2 { self.interpolate(1) } else { left };
                self.position = self.position.wrapping_add(STEP);
                (left, right)
            } else {
                (0, 0)
            };
            let left_bytes = (left.clamp(-32768, 32767) as i16).to_le_bytes();
            let right_bytes = (right.clamp(-32768, 32767) as i16).to_le_bytes();
            ring[offset..offset + 2].copy_from_slice(&left_bytes);
            ring[offset + 2..offset + 4].copy_from_slice(&right_bytes);
            offset += FRAME_BYTES;
            self.generated_frames += 1;
        }
        FRAGMENT_FRAMES
    }
}
