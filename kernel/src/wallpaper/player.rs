//! In-kernel MP4/H.264 wallpaper player.
//!
//! The player owns the decoded frame timeline and is driven from
//! `wallpaper::runtime::poll()` by the display thread. Frames are decoded on
//! demand, so memory stays bounded by the current picture plus the reference
//! pictures instead of the whole clip.

use alloc::vec::Vec;

use super::h264::bitreader::rbsp_from_ebsp;
use super::h264::mp4::{parse_mp4, Mp4Video};
use super::h264::sps::parse_sps;
use super::h264::{Decoder, YuvFrame};
use super::video;
use crate::sync::SpinLock;

struct Player {
    data: Vec<u8>,
    mp4: Mp4Video,
    decoder: Decoder,
    next_sample: usize,
    current_frame: Option<YuvFrame>,
    needs_present: bool,
    start_ms: u64,
    paused_at: Option<u64>,
    last_media_ms: u64,
    duration_ms: u64,
}

enum Action {
    None,
    Present(u32, u32, Vec<u32>),
    Error(&'static str),
}

static PLAYER: SpinLock<Option<Player>> = SpinLock::new(None);

fn sample_pts_ms(sample_ticks: u64, timescale: u32) -> u64 {
    ((sample_ticks as u128 * 1000) / timescale as u128) as u64
}

impl Player {
    fn new(data: Vec<u8>) -> Result<Self, &'static str> {
        if data.is_empty() || data.len() as u64 > video::MAX_FILE_BYTES {
            return Err("video exceeds size or rate limit");
        }
        let mp4 = parse_mp4(&data)?;
        if mp4.samples.is_empty() {
            return Err("MP4 has no samples");
        }
        let sps_nal = mp4.sps.first().ok_or("MP4 has no SPS")?;
        let payload = if sps_nal.first().is_some_and(|b| (b & 0x1f) == 7) {
            &sps_nal[1..]
        } else {
            &sps_nal[..]
        };
        let rbsp = rbsp_from_ebsp(payload);
        let sps = parse_sps(&rbsp)?;
        if sps.mb_width.saturating_mul(16) > video::MAX_WIDTH as usize
            || sps.mb_height.saturating_mul(16) > video::MAX_HEIGHT as usize
        {
            return Err("video exceeds size or rate limit");
        }
        let fps = if mp4.samples.len() >= 2 {
            let dt = mp4.samples[1].pts_ticks.saturating_sub(mp4.samples[0].pts_ticks);
            if dt == 0 {
                0
            } else {
                ((mp4.timescale as u64 + dt / 2) / dt).min(u32::MAX as u64) as u32
            }
        } else {
            1
        };
        video::validate_stream(
            b"avc1",
            sps.profile_idc,
            mp4.width as u32,
            mp4.height as u32,
            fps,
            data.len() as u64,
        )
        .map_err(|error| error.message())?;
        let mut decoder = Decoder::new();
        decoder.push_parameter_sets(&mp4.sps, &mp4.pps)?;
        let first = mp4.samples[0];
        let off = first.offset as usize;
        let end = off
            .checked_add(first.size as usize)
            .filter(|&e| e <= data.len())
            .ok_or("MP4 sample exceeds file")?;
        let mut out = Vec::new();
        decoder.decode_avcc(&data[off..end], mp4.length_size, &mut out)?;
        let current_frame = out.pop().ok_or("first sample produced no frame")?;
        let n = mp4.samples.len();
        let duration_ticks = if n >= 2 {
            let last = mp4.samples[n - 1].pts_ticks;
            let prev = mp4.samples[n - 2].pts_ticks;
            let delta = last.saturating_sub(prev).max(1);
            last.saturating_add(delta)
        } else {
            1
        };
        let duration_ms = sample_pts_ms(duration_ticks, mp4.timescale).max(1);
        Ok(Self {
            data,
            mp4,
            decoder,
            next_sample: 1,
            current_frame: Some(current_frame),
            needs_present: true,
            start_ms: super::runtime::now_ms(),
            paused_at: None,
            last_media_ms: 0,
            duration_ms,
        })
    }

    fn reset_for_loop(&mut self) -> Result<(), &'static str> {
        let mut decoder = Decoder::new();
        decoder.push_parameter_sets(&self.mp4.sps, &self.mp4.pps)?;
        self.decoder = decoder;
        self.next_sample = 0;
        self.current_frame = None;
        self.needs_present = true;
        Ok(())
    }
}

fn frame_to_argb(frame: &YuvFrame) -> Option<Vec<u32>> {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 || frame.y.len() < w * h {
        return None;
    }
    let count = w.checked_mul(h)?;
    let mut pixels = Vec::new();
    if pixels.try_reserve_exact(count).is_err() {
        return None;
    }
    pixels.resize(count, 0);
    let cw = w / 2;
    for row in 0..h {
        let y_row = row * w;
        let c_row = (row / 2) * cw;
        for col in 0..w {
            let y = frame.y[y_row + col];
            let u = frame.u.get(c_row + col / 2).copied().unwrap_or(128);
            let v = frame.v.get(c_row + col / 2).copied().unwrap_or(128);
            let rgb = YuvFrame::yuv_to_rgb(y, u, v);
            pixels[y_row + col] = 0xFF00_0000
                | ((rgb[0] as u32) << 16)
                | ((rgb[1] as u32) << 8)
                | (rgb[2] as u32);
        }
    }
    Some(pixels)
}

/// Start playing an MP4 from an already loaded buffer.
pub fn start_bytes(data: Vec<u8>) -> Result<(), &'static str> {
    let player = Player::new(data)?;
    *PLAYER.lock() = Some(player);
    Ok(())
}

/// Start playing an MP4 file from the VFS with the shell account's rights.
pub fn start_path(path: &str) -> Result<(), &'static str> {
    let data = crate::vfs::read_file(path, crate::users::shell_uid(), crate::users::shell_gid())?;
    start_bytes(data)
}

/// Start playing `WALL.MP4` from the boot volume (ESP).
pub fn start_boot() -> Result<(), &'static str> {
    let data = super::boot::boot_volume_file(super::WALLPAPER_MP4_FILE)
        .ok_or("WALL.MP4 is not readable from the boot volume")?;
    start_bytes(data)
}

pub fn stop() -> bool {
    PLAYER.lock().take().is_some()
}

pub fn active() -> bool {
    PLAYER.lock().is_some()
}

pub fn pause() -> bool {
    let mut guard = PLAYER.lock();
    match guard.as_mut() {
        Some(player) => {
            if player.paused_at.is_none() {
                player.paused_at = Some(super::runtime::now_ms());
            }
            true
        }
        None => false,
    }
}

pub fn resume() -> bool {
    let mut guard = PLAYER.lock();
    match guard.as_mut() {
        Some(player) => {
            if let Some(at) = player.paused_at.take() {
                player.start_ms = player
                    .start_ms
                    .saturating_add(super::runtime::now_ms().saturating_sub(at));
            }
            true
        }
        None => false,
    }
}

/// Decode any frame whose time has arrived, then present the newest one.
/// Returns true while an MP4 player owns the desktop, so the AWV1 path stays
/// idle; false lets `runtime::poll()` process the ring-3 queue as before.
pub fn poll() -> bool {
    let action = {
        let mut guard = PLAYER.lock();
        let Some(player) = guard.as_mut() else {
            return false;
        };
        if player.paused_at.is_some() {
            return true;
        }
        let now = super::runtime::now_ms();
        let elapsed = now.saturating_sub(player.start_ms);
        let media_ms = elapsed % player.duration_ms;
        let mut error: Option<&'static str> = None;
        if media_ms < player.last_media_ms {
            if let Err(e) = player.reset_for_loop() {
                error = Some(e);
            }
        }
        player.last_media_ms = media_ms;
        if error.is_none() {
            let n = player.mp4.samples.len();
            while player.next_sample < n {
                let idx = player.next_sample;
                let sample = player.mp4.samples[idx];
                let pts_ms = sample_pts_ms(sample.pts_ticks, player.mp4.timescale);
                if pts_ms > media_ms {
                    break;
                }
                let off = sample.offset as usize;
                let Some(end) = off
                    .checked_add(sample.size as usize)
                    .filter(|&e| e <= player.data.len())
                else {
                    error = Some("MP4 sample exceeds file");
                    break;
                };
                let mut out = Vec::new();
                let result = {
                    let data = &player.data[off..end];
                    let length_size = player.mp4.length_size;
                    player.decoder.decode_avcc(data, length_size, &mut out)
                };
                match result {
                    Ok(_) => {
                        if let Some(frame) = out.pop() {
                            player.current_frame = Some(frame);
                            player.needs_present = true;
                        }
                        player.next_sample += 1;
                    }
                    Err(e) => {
                        error = Some(e);
                        break;
                    }
                }
            }
        }
        if let Some(e) = error {
            *guard = None;
            Action::Error(e)
        } else if player.needs_present {
            if let Some(frame) = player.current_frame.as_ref() {
                match frame_to_argb(frame) {
                    Some(pixels) => {
                        let w = frame.width as u32;
                        let h = frame.height as u32;
                        player.needs_present = false;
                        Action::Present(w, h, pixels)
                    }
                    None => {
                        *guard = None;
                        Action::Error("frame conversion out of memory")
                    }
                }
            } else {
                Action::None
            }
        } else {
            Action::None
        }
    };
    match action {
        Action::None => true,
        Action::Present(w, h, pixels) => {
            let _ = super::boot::present_frame(w, h, &pixels);
            true
        }
        Action::Error(_) => {
            let _ = super::boot::restore_static();
            true
        }
    }
}
