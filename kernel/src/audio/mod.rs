//! ANGEL AUDIO — Intel High Definition Audio output.
//!
//! [`init`] finds the PCI controller, resets it, probes the codec and routes
//! one analog output converter to a speaker, headphone or line-out pin.
//! [`play_tone`] generates a 48 kHz, 16-bit, stereo sine into the DMA ring and
//! keeps it filled from a timer-driven LPIB poll loop until the request ends.

pub mod codec;
pub mod hda;
pub mod protocol;
pub mod wave;

pub use hda::{Report, ToneReport};

pub const BOOT_BEEP_HZ: u32 = hda::BOOT_BEEP_HZ;
pub const BOOT_BEEP_MS: u32 = hda::BOOT_BEEP_MS;

pub fn init() -> Report {
    hda::init()
}

pub fn report() -> Report {
    hda::report()
}

pub fn ready() -> bool {
    hda::ready()
}

pub fn volume() -> Option<u8> { hda::volume() }

pub fn set_volume(percent: u8) -> Result<u8, &'static str> { hda::set_volume(percent) }

pub fn play_tone(hz: u32, ms: u32) -> Result<ToneReport, &'static str> {
    hda::play_tone(hz, ms)
}
