//! ANGEL PLAYER — the WAV player window and its demo tone.
//!
//! The kernel has no window manager and no compositor: there is one linear
//! framebuffer and one bitmap font (`splash.rs`). The player therefore draws
//! itself as a panel in the bottom right of the framebuffer with the same font
//! and the same grey pixels the console uses. It is a window only in the sense
//! that it owns a rectangle: no dragging, no stacking, no mouse.
//!
//! The panel shows the file name, the position and the length, a progress bar,
//! the play or pause state, and one line for errors. Everything on it comes
//! from [`crate::splash`]; there is no second font and no second drawing path.
//!
//! Playback is non-blocking: `tick` services the device and repaints. The demo
//! at boot is the one exception, because it has to wait for its own tone.

use crate::audio::{self, Info};
use crate::splash;
use crate::wav;

const PANEL_WIDTH: u32 = 468;
const PANEL_MARGIN: u32 = 16;
const GREY_BACKGROUND: u8 = 0;
const GREY_BORDER: u8 = 90;
const GREY_LABEL: u8 = 150;
const GREY_TEXT: u8 = 225;
const GREY_BAR: u8 = 210;
const GREY_TRACK: u8 = 50;
const GREY_ERROR: u8 = 235;

/// Rendered size of the demo tone: 400 ms of 16-bit stereo at 48 kHz plus a
/// 44-byte RIFF header. The buffer lives in BSS so nothing is allocated.
const DEMO_RATE: u32 = 48_000;
const DEMO_MS: u32 = 400;
const DEMO_HZ: u32 = 440;
const DEMO_BYTES: usize = (DEMO_RATE as usize * DEMO_MS as usize / 1000) * 4;
const DEMO_TOTAL: usize = DEMO_BYTES + 44;

static mut DEMO: [u8; DEMO_TOTAL] = [0; DEMO_TOTAL];
static mut DEMO_NAME: &str = "demo.wav";

fn put_u16(target: &mut [u8], at: usize, value: u16) {
    target[at] = value as u8;
    target[at + 1] = (value >> 8) as u8;
}

fn put_u32(target: &mut [u8], at: usize, value: u32) {
    target[at] = value as u8;
    target[at + 1] = (value >> 8) as u8;
    target[at + 2] = (value >> 16) as u8;
    target[at + 3] = (value >> 24) as u8;
}

/// Write a valid stereo 16-bit RIFF/WAVE tone into the demo buffer. The tone is
/// a triangle wave, which needs no sine table and no floating point.
fn build_demo() -> &'static [u8] {
    // SAFETY: the demo buffer is written once, at boot, by the thread that then
    // hands it to the audio engine. Nothing else writes it.
    let buffer = unsafe { &mut *core::ptr::addr_of_mut!(DEMO) };
    buffer[0..4].copy_from_slice(b"RIFF");
    put_u32(buffer, 4, (DEMO_TOTAL - 8) as u32);
    buffer[8..12].copy_from_slice(b"WAVE");
    buffer[12..16].copy_from_slice(b"fmt ");
    put_u32(buffer, 16, 16);
    put_u16(buffer, 20, 1);
    put_u16(buffer, 22, 2);
    put_u32(buffer, 24, DEMO_RATE);
    put_u32(buffer, 28, DEMO_RATE * 4);
    put_u16(buffer, 32, 4);
    put_u16(buffer, 34, 16);
    buffer[36..40].copy_from_slice(b"data");
    put_u32(buffer, 40, DEMO_BYTES as u32);

    let frames = DEMO_RATE as usize * DEMO_MS as usize / 1000;
    let period = DEMO_RATE as usize / DEMO_HZ as usize;
    let mut frame = 0usize;
    while frame < frames {
        // Triangle: rise for half a period, fall for the rest.
        let phase = frame % period;
        let half = period / 2;
        let amplitude = if phase < half {
            (phase as i32 * 2 * 9_000) / half as i32 - 9_000
        } else {
            9_000 - ((phase - half) as i32 * 2 * 9_000) / (period - half) as i32
        };
        // A short fade in and out keeps the start and the end free of a click.
        let ramp = frames / 40;
        let gain = if frame < ramp {
            frame as i32 * 32 / ramp as i32
        } else if frame + ramp > frames {
            ((frames - frame) as i32 * 32 / ramp as i32).min(32)
        } else {
            32
        };
        let sample = (amplitude * gain / 32) as i16;
        let at = 44 + frame * 4;
        buffer[at..at + 2].copy_from_slice(&sample.to_le_bytes());
        buffer[at + 2..at + 4].copy_from_slice(&sample.to_le_bytes());
        frame += 1;
    }
    &buffer[..DEMO_TOTAL]
}

fn millis(ms: u64) -> (u64, u64) {
    let seconds = ms / 1000;
    (seconds / 60, seconds % 60)
}

fn draw_time(x: u32, y: u32, grey: u8, ms: u64) {
    let cell = splash::cell_size().0;
    let (minutes, seconds) = millis(ms);
    splash::draw_number(x, y, grey, minutes);
    splash::draw_text(x + cell * 2, y, grey, ":");
    if seconds < 10 {
        splash::draw_text(x + cell * 3, y, grey, "0");
        splash::draw_number(x + cell * 4, y, grey, seconds);
    } else {
        splash::draw_number(x + cell * 3, y, grey, seconds);
    }
}

/// Draw the whole panel. `error` is shown on the last line; an empty string
/// leaves the line blank.
pub fn draw(name: &str, state: &str, ms: u64, total_ms: u64, error: &str) {
    let screen = splash::info();
    if !screen.valid || screen.width < PANEL_WIDTH + 2 * PANEL_MARGIN {
        return;
    }
    let height = 6 * 15 + 20;
    let left = screen.width - PANEL_WIDTH - PANEL_MARGIN;
    let top = screen.height.saturating_sub(height + PANEL_MARGIN);

    let cell = splash::cell_size().0;
    splash::fill_rect(left, top, PANEL_WIDTH, height, GREY_BACKGROUND);
    splash::frame_rect(left, top, PANEL_WIDTH, height, GREY_BORDER);
    splash::draw_text(left + 12, top + 10, GREY_LABEL, "ANGEL PLAYER");
    splash::draw_text(left + 12, top + 28, GREY_TEXT, "file");
    splash::draw_text(left + 12 + cell * 6, top + 28, GREY_TEXT, name);
    splash::draw_text(left + 12, top + 46, GREY_LABEL, "state");
    splash::draw_text(left + 12 + cell * 6, top + 46, GREY_TEXT, state);
    draw_time(left + PANEL_WIDTH - 12 - cell * 11, top + 46, GREY_LABEL, ms);
    splash::draw_text(left + PANEL_WIDTH - 12 - cell * 5, top + 46, GREY_LABEL, "/");
    draw_time(left + PANEL_WIDTH - 12 - cell * 4, top + 46, GREY_LABEL, total_ms);

    let track_left = left + 12;
    let track_top = top + 72;
    let track_width = PANEL_WIDTH - 24;
    splash::fill_rect(track_left, track_top, track_width, 8, GREY_TRACK);
    if total_ms != 0 {
        let done = (ms.min(total_ms) * track_width as u64 / total_ms) as u32;
        splash::fill_rect(track_left, track_top, done, 8, GREY_BAR);
    }

    if !error.is_empty() {
        splash::draw_text(left + 12, top + 92, GREY_ERROR, "error");
        splash::draw_text(left + 12 + cell * 6, top + 92, GREY_ERROR, error);
    }
}

/// Play a finished WAV image and paint the panel until the tone ends.
pub fn play(name: &'static str, bytes: &'static [u8]) -> Result<(), &'static str> {
    let parsed = wav::parse(bytes)?;
    audio::play(parsed.data, parsed.format)?;
    let total = parsed.duration_ms() as u64;
    let mut error = "";
    let mut spinned = 0u32;
    loop {
        audio::pump();
        let ms = elapsed_ms(parsed.format.rate);
        draw(name, "play", ms, total, error);
        if audio::finished() || spinned > 100_000 {
            break;
        }
        if audio::underruns() > 0 && error.is_empty() {
            error = "ring ran dry";
        }
        spin_ms(4);
        spinned += 1;
    }
    audio::stop();
    let final_state = if error.is_empty() { "done" } else { "done, error" };
    draw(name, final_state, total.min(ms_of(parsed.format.rate, audio::played_frames())), total, error);
    Ok(())
}

fn ms_of(rate: u32, frames: u64) -> u64 {
    (frames * 1000) / rate.max(1) as u64
}

fn elapsed_ms(rate: u32) -> u64 {
    ms_of(rate, audio::played_frames())
}

/// Busy-wait using the calibrated TSC. The boot thread has nothing else to do
/// while the demo tone plays, and the shell must not be blocked mid-command.
fn spin_ms(ms: u32) {
    let hz = crate::cpu::info().tsc_hz.max(1);
    let ticks = (hz / 1000).saturating_mul(ms as u64);
    let start = unsafe { core::arch::x86_64::_rdtsc() };
    while unsafe { core::arch::x86_64::_rdtsc() }.wrapping_sub(start) < ticks {
        core::hint::spin_loop();
    }
}

/// The demo the boot path and the shell both call: generate a 440 Hz tone,
/// play it through the real device, and leave the panel showing the result.
pub fn demo() -> Result<(), &'static str> {
    let info: Info = audio::info();
    if !info.initialized {
        let reason = if info.error.is_empty() {
            "audio is not initialised"
        } else {
            info.error
        };
        draw("demo.wav", "idle", 0, 0, reason);
        return Err(reason);
    }
    let bytes = build_demo();
    // SAFETY: the demo name is a static string literal.
    let name = unsafe { DEMO_NAME };
    play(name, bytes)
}

/// Service one player step: keep the device fed and repaint. Returns true while
/// a stream is still running.
pub fn tick() -> bool {
    if !audio::is_playing() {
        return false;
    }
    audio::pump();
    true
}

/// Report the current panel state without drawing, for the shell.
pub fn status() -> (&'static str, u32, u8) {
    let state = if audio::is_paused() {
        "pause"
    } else if audio::is_playing() {
        "play"
    } else {
        "idle"
    };
    (state, audio::info().rate, audio::volume())
}
