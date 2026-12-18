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
pub mod wav;

pub use hda::{Report, ToneReport, WavReport};
pub use wav::WavInfo;

pub const BOOT_BEEP_HZ: u32 = hda::BOOT_BEEP_HZ;
pub const BOOT_BEEP_MS: u32 = hda::BOOT_BEEP_MS;

/// Volume and mute live in `/etc/settings.conf` beside the desktop settings.
/// Other keys in that file are preserved when the audio state is written.
#[cfg(any(target_os = "none", target_os = "uefi"))]
fn audio_state() -> (u8, bool) {
    use crate::settings::{FileStore, Store, PATH};
    let mut store = FileStore;
    let mut volume = 100u8;
    let mut muted = false;
    if let Some(bytes) = store.read(PATH) {
        if let Ok(text) = core::str::from_utf8(&bytes) {
            for line in text.lines() {
                let line = line.split('#').next().unwrap_or("");
                let Some((key, value)) = line.split_once('=') else { continue; };
                match key.trim() {
                    "volume" => {
                        if let Ok(percent) = value.trim().parse::<i64>() {
                            volume = percent.clamp(0, 100) as u8;
                        }
                    }
                    "mute" => muted = value.trim() == "true",
                    _ => {}
                }
            }
        }
    }
    (volume, muted)
}

#[cfg(any(target_os = "none", target_os = "uefi"))]
fn save_audio_state(volume: u8, muted: bool) -> bool {
    use crate::settings::{merge_preserving, FileStore, Store, PATH};
    use core::fmt::Write;
    let mut encoded = alloc::string::String::new();
    let _ = writeln!(encoded, "volume={}", volume.min(100));
    let _ = writeln!(encoded, "mute={}", muted);
    const KEYS: &[&str] = &["volume", "mute"];
    let mut store = FileStore;
    let text = match store.read(PATH) {
        Some(bytes) => {
            if bytes.len() > 16 * 1024 { return false; }
            let Ok(existing) = core::str::from_utf8(&bytes) else { return false; };
            merge_preserving(existing, KEYS, &encoded)
        }
        None => encoded,
    };
    store.write(PATH, text.as_bytes())
}

pub fn init() -> Report {
    let report = hda::init();
    if report.ready {
        #[cfg(any(target_os = "none", target_os = "uefi"))]
        {
            let (volume, muted) = audio_state();
            let _ = hda::set_volume(volume);
            let _ = hda::set_muted(muted);
        }
    }
    report
}

pub fn report() -> Report {
    hda::report()
}

pub fn ready() -> bool {
    hda::ready()
}

pub fn volume() -> Option<u8> { hda::volume() }

pub fn muted() -> bool { hda::muted() }

pub fn set_volume(percent: u8) -> Result<u8, &'static str> {
    let applied = hda::set_volume(percent)?;
    #[cfg(any(target_os = "none", target_os = "uefi"))]
    {
        let _ = save_audio_state(applied, hda::muted());
    }
    Ok(applied)
}

pub fn set_muted(mute: bool) -> Result<bool, &'static str> {
    let applied = hda::set_muted(mute)?;
    #[cfg(any(target_os = "none", target_os = "uefi"))]
    {
        let _ = save_audio_state(hda::volume().unwrap_or(100), applied);
    }
    Ok(applied)
}

pub fn toggle_muted() -> Result<bool, &'static str> {
    set_muted(!hda::muted())
}

pub fn play_tone(hz: u32, ms: u32) -> Result<ToneReport, &'static str> {
    hda::play_tone(hz, ms)
}

pub fn play_wav(data: &[u8]) -> Result<WavReport, &'static str> {
    hda::play_wav(data)
}
