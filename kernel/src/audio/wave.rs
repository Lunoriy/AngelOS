//! ANGEL AUDIO WAVE — 48 kHz stereo sine generation and LPIB refill tracking.
//!
//! The controller reads a four-fragment ring by DMA. Fragment 0..3 are filled
//! before RUN is set; every time the link position crosses into the next
//! fragment, the fragment that just finished is filled again with the next
//! block of the sound. No floating point is used, so this also works before
//! any FPU state has been prepared.

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
pub const FRAME_BYTES: usize = 4; // two signed 16-bit samples
pub const FRAGMENT_FRAMES: usize = 1024;
pub const FRAGMENT_BYTES: usize = FRAGMENT_FRAMES * FRAME_BYTES;
pub const FRAGMENTS: usize = 4;
pub const RING_BYTES: usize = FRAGMENT_BYTES * FRAGMENTS;
pub const AMPLITUDE: i32 = 12_288; // 0x3000, about -8.5 dBFS

/// Convert a duration in milliseconds to stereo frames at [`SAMPLE_RATE`].
pub fn frames_for_ms(ms: u32) -> u64 {
    ms as u64 * SAMPLE_RATE as u64 / 1000
}

const SINE_TABLE: [i16; 256] = [
        0,    804,   1608,   2410,   3212,   4011,   4808,   5602,
     6393,   7179,   7962,   8739,   9512,  10278,  11039,  11793,
    12539,  13279,  14010,  14732,  15446,  16151,  16846,  17530,
    18204,  18868,  19519,  20159,  20787,  21403,  22005,  22594,
    23170,  23731,  24279,  24811,  25329,  25832,  26319,  26790,
    27245,  27683,  28105,  28510,  28898,  29268,  29621,  29956,
    30273,  30571,  30852,  31113,  31356,  31580,  31785,  31971,
    32137,  32285,  32412,  32521,  32609,  32678,  32728,  32757,
    32767,  32757,  32728,  32678,  32609,  32521,  32412,  32285,
    32137,  31971,  31785,  31580,  31356,  31113,  30852,  30571,
    30273,  29956,  29621,  29268,  28898,  28510,  28105,  27683,
    27245,  26790,  26319,  25832,  25329,  24811,  24279,  23731,
    23170,  22594,  22005,  21403,  20787,  20159,  19519,  18868,
    18204,  17530,  16846,  16151,  15446,  14732,  14010,  13279,
    12539,  11793,  11039,  10278,   9512,   8739,   7962,   7179,
     6393,   5602,   4808,   4011,   3212,   2410,   1608,    804,
        0,   -804,  -1608,  -2410,  -3212,  -4011,  -4808,  -5602,
    -6393,  -7179,  -7962,  -8739,  -9512, -10278, -11039, -11793,
   -12539, -13279, -14010, -14732, -15446, -16151, -16846, -17530,
   -18204, -18868, -19519, -20159, -20787, -21403, -22005, -22594,
   -23170, -23731, -24279, -24811, -25329, -25832, -26319, -26790,
   -27245, -27683, -28105, -28510, -28898, -29268, -29621, -29956,
   -30273, -30571, -30852, -31113, -31356, -31580, -31785, -31971,
   -32137, -32285, -32412, -32521, -32609, -32678, -32728, -32757,
   -32767, -32757, -32728, -32678, -32609, -32521, -32412, -32285,
   -32137, -31971, -31785, -31580, -31356, -31113, -30852, -30571,
   -30273, -29956, -29621, -29268, -28898, -28510, -28105, -27683,
   -27245, -26790, -26319, -25832, -25329, -24811, -24279, -23731,
   -23170, -22594, -22005, -21403, -20787, -20159, -19519, -18868,
   -18204, -17530, -16846, -16151, -15446, -14732, -14010, -13279,
   -12539, -11793, -11039, -10278,  -9512,  -8739,  -7962,  -7179,
    -6393,  -5602,  -4808,  -4011,  -3212,  -2410,  -1608,   -804,
];

fn phase_step(hz: u32) -> u32 {
    (((hz as u64) << 32) / SAMPLE_RATE as u64) as u32
}

fn table_sample(phase: u32) -> i16 {
    let index = (phase >> 24) as usize & 0xFF;
    let next = (index + 1) & 0xFF;
    let fraction = ((phase >> 8) & 0xFFFF) as i32;
    let left = SINE_TABLE[index] as i32;
    let right = SINE_TABLE[next] as i32;
    let value = left + (((right - left) * fraction) >> 16);
    ((value as i64 * AMPLITUDE as i64) / 32_767) as i16
}

/// Continuous sine generator. `frame` counts every generated frame, including
/// the silent tail after `total_frames`; the phase advances only for tone
/// frames, so block boundaries never change the frequency or add a click.
#[derive(Clone, Copy)]
pub struct ToneGenerator {
    total_frames: u64,
    generated_frames: u64,
    phase: u32,
    step: u32,
}

impl ToneGenerator {
    pub fn new(hz: u32, total_frames: u64) -> Self {
        Self {
            total_frames,
            generated_frames: 0,
            phase: 0,
            step: phase_step(hz),
        }
    }

    pub fn total_frames(&self) -> u64 {
        self.total_frames
    }

    pub fn generated_frames(&self) -> u64 {
        self.generated_frames
    }

    /// Fill one fragment of the ring with the next 1024 stereo frames.
    pub fn fill_fragment(&mut self, ring: &mut [u8], fragment: usize) -> usize {
        if fragment >= FRAGMENTS || ring.len() < RING_BYTES {
            return 0;
        }
        let base = fragment * FRAGMENT_BYTES;
        let mut offset = base;
        let end = base + FRAGMENT_BYTES;
        while offset + FRAME_BYTES <= end {
            let sample = if self.generated_frames < self.total_frames {
                let value = table_sample(self.phase);
                self.phase = self.phase.wrapping_add(self.step);
                value
            } else {
                0
            };
            let bytes = sample.to_le_bytes();
            ring[offset..offset + 2].copy_from_slice(&bytes);
            ring[offset + 2..offset + 4].copy_from_slice(&bytes);
            offset += FRAME_BYTES;
            self.generated_frames += 1;
        }
        FRAGMENT_FRAMES
    }
}

/// Set of ring fragments that finished since the last observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub fragments: [u8; FRAGMENTS],
    pub count: usize,
}

/// Convert link-position-buffer moves into completed fragments. The caller
/// polls at least once per fragment (the poll loop runs every 500 us and a
/// fragment lasts 21.3 ms); a larger jump queues every fragment in order.
#[derive(Clone, Copy)]
pub struct Refill {
    last_active: u8,
    completed_fragments: u64,
}

impl Refill {
    pub const fn new() -> Self {
        Self {
            last_active: 0,
            completed_fragments: 0,
        }
    }

    pub fn observe(&mut self, lpib: u32) -> Progress {
        let position = lpib as usize % RING_BYTES;
        let active = (position / FRAGMENT_BYTES) as u8;
        let steps = (active + FRAGMENTS as u8 - self.last_active) % FRAGMENTS as u8;
        let mut progress = Progress {
            fragments: [0; FRAGMENTS],
            count: 0,
        };
        if steps == 0 {
            return progress;
        }
        let mut index = 0usize;
        while index < steps as usize && index < FRAGMENTS {
            progress.fragments[index] = (self.last_active + index as u8) % FRAGMENTS as u8;
            index += 1;
        }
        progress.count = index;
        self.last_active = active;
        self.completed_fragments += progress.count as u64;
        progress
    }

    pub fn completed_fragments(&self) -> u64 {
        self.completed_fragments
    }

    pub fn last_active(&self) -> u8 {
        self.last_active
    }

    /// Frames the controller has consumed, derived from the number of
    /// completed fragments plus the offset inside the active fragment.
    pub fn played_frames(&self, lpib: u32) -> u64 {
        let inside = (lpib as usize % FRAGMENT_BYTES) / FRAME_BYTES;
        self.completed_fragments * FRAGMENT_FRAMES as u64 + inside as u64
    }
}

/// Peak absolute sample value of a stereo 16-bit buffer.
pub fn peak(samples: &[u8]) -> u16 {
    let mut highest = 0u16;
    let mut offset = 0usize;
    while offset + 1 < samples.len() {
        let value = i16::from_le_bytes([samples[offset], samples[offset + 1]]);
        let magnitude = value.unsigned_abs();
        if magnitude > highest {
            highest = magnitude;
        }
        offset += 2;
    }
    highest
}

/// Root-mean-square of a stereo 16-bit buffer, rounded to the nearest integer.
pub fn rms(samples: &[u8]) -> u32 {
    let mut sum = 0u128;
    let mut count = 0u128;
    let mut offset = 0usize;
    while offset + 1 < samples.len() {
        let value = i16::from_le_bytes([samples[offset], samples[offset + 1]]) as i128;
        sum += (value * value) as u128;
        count += 1;
        offset += 2;
    }
    if count == 0 {
        return 0;
    }
    let mean = sum / count;
    let mut root = 0u128;
    while (root + 1) * (root + 1) <= mean {
        root += 1;
    }
    if (root + 1) * (root + 1) - mean < mean - root * root {
        root += 1;
    }
    root as u32
}
