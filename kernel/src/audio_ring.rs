//! ANGEL AUDIO RING — the sample ring the player fills and the device drains.
//!
//! This module is arithmetic only: no ports, no DMA, no interrupts. The device
//! side lives in [`crate::audio`]. Keeping the accounting separate means the
//! same code runs in the kernel and in `tests/audio_host.rs`.
//!
//! The ring stores whole frames. A write that would split a frame is truncated
//! at the frame boundary instead of tearing one sample pair apart, so the
//! device never sees half a stereo frame.
//!
//! Volume is software scaling on the same five-bit attenuation scale the AC'97
//! master volume register uses: step 0 is full scale, step 31 is silence. One
//! number therefore goes to the codec register and to the sample scaler, and
//! the two cannot drift apart. The ramp is linear; it is not a true 1.5 dB
//! logarithmic law, and the documentation says so.

/// Number of attenuation steps, matching the AC'97 master volume field.
pub const VOLUME_STEPS: u8 = 32;

/// Default attenuation step. A third of the range down from full scale, loud
/// enough to hear on a laptop speaker and quiet enough not to startle.
pub const DEFAULT_VOLUME: u8 = 10;

const FULL_SCALE_Q15: i32 = 32_768;

/// One step's gain in Q15: full scale at step 0, zero at the last step.
pub fn gain_q15(step: u8) -> i32 {
    let step = step.min(VOLUME_STEPS - 1) as i32;
    let remaining = (VOLUME_STEPS as i32 - 1) - step;
    (remaining * FULL_SCALE_Q15) / (VOLUME_STEPS as i32 - 1)
}

/// Scale one 16-bit sample by an attenuation step.
pub fn scale_sample(sample: i16, step: u8) -> i16 {
    let scaled = (sample as i32 * gain_q15(step)) >> 15;
    if scaled > i16::MAX as i32 {
        i16::MAX
    } else if scaled < i16::MIN as i32 {
        i16::MIN
    } else {
        scaled as i16
    }
}

/// The five-bit value written to the codec's master volume register.
pub fn register_step(step: u8) -> u8 {
    step.min(VOLUME_STEPS - 1) & 0x1F
}

/// A single-producer, single-consumer byte ring that only moves whole frames.
pub struct Ring<const N: usize> {
    store: [u8; N],
    read: usize,
    write: usize,
    filled: usize,
    frame: usize,
    underruns: u64,
    overruns: u64,
}

impl<const N: usize> Ring<N> {
    /// `frame` is the size of one frame in bytes: 1 for mono 8-bit, 4 for
    /// stereo 16-bit. A zero is treated as one so a bad call cannot divide by
    /// zero.
    pub const fn new(frame: usize) -> Self {
        let frame = if frame == 0 { 1 } else { frame };
        Ring {
            store: [0; N],
            read: 0,
            write: 0,
            filled: 0,
            frame,
            underruns: 0,
            overruns: 0,
        }
    }

    /// Capacity in bytes, rounded down to whole frames.
    pub fn capacity(&self) -> usize {
        N - N % self.frame
    }

    pub fn frame_bytes(&self) -> usize {
        self.frame
    }

    pub fn filled(&self) -> usize {
        self.filled
    }

    pub fn free(&self) -> usize {
        self.capacity() - self.filled
    }

    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    pub fn overruns(&self) -> u64 {
        self.overruns
    }

    pub fn clear(&mut self) {
        self.read = 0;
        self.write = 0;
        self.filled = 0;
    }

    /// Copy sample bytes in and return how many bytes were stored. A trailing
    /// partial frame in `bytes` is dropped; a full ring stores what fits.
    pub fn write(&mut self, bytes: &[u8]) -> usize {
        let capacity = self.capacity();
        if capacity == 0 {
            return 0;
        }
        let wanted = bytes.len() - bytes.len() % self.frame;
        let room = capacity - self.filled;
        if wanted > room {
            self.overruns += 1;
        }
        let count = wanted.min(room);
        let mut copied = 0;
        while copied < count {
            let until_wrap = capacity - self.write;
            let step = (count - copied).min(until_wrap);
            self.store[self.write..self.write + step].copy_from_slice(&bytes[copied..copied + step]);
            self.write = (self.write + step) % capacity;
            copied += step;
        }
        self.filled += count;
        count
    }

    /// Read sample bytes out. A short read counts as one underrun, and the rest
    /// of `out` keeps whatever the caller wrote there.
    pub fn read(&mut self, out: &mut [u8]) -> usize {
        let capacity = self.capacity();
        if capacity == 0 {
            return 0;
        }
        let wanted = out.len() - out.len() % self.frame;
        let available = self.filled - self.filled % self.frame;
        let count = wanted.min(available);
        let mut copied = 0;
        while copied < count {
            let until_wrap = capacity - self.read;
            let step = (count - copied).min(until_wrap);
            out[copied..copied + step].copy_from_slice(&self.store[self.read..self.read + step]);
            self.read = (self.read + step) % capacity;
            copied += step;
        }
        self.filled -= count;
        if count < wanted {
            self.underruns += 1;
        }
        count
    }
}
