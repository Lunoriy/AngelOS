//! Video playback for pages: an MP4 file in memory and its H.264 picture track.
//!
//! The player never waits. The page calls [`Player::advance`] with the time that
//! passed and gets at most one new picture back, so scrolling stays possible
//! while a video runs. When the processor cannot keep up, the video runs slower
//! instead of skipping pictures, because later pictures build on earlier ones.

use super::image::Image;
use crate::wallpaper::h264::mp4::{parse_mp4, Mp4Video};
use crate::wallpaper::h264::{Decoder, YuvFrame};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

/// Largest picture a page may play.
const MAX_PIXELS: usize = 1920 * 1088;

pub struct Player {
    data: Vec<u8>,
    file: Mp4Video,
    decoder: Decoder,
    next: usize,
    /// Pictures decoded ahead of their time, in display order.
    ready: Vec<(u64, YuvFrame)>,
    position: u64,
    pub duration: u64,
    pub playing: bool,
    pub repeat: bool,
    pub frame: Option<Rc<Image>>,
}

fn picture(frame: &YuvFrame) -> Option<Image> {
    let (w, h) = (frame.width, frame.height);
    if w == 0 || h == 0 || frame.y.len() < w * h { return None; }
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(w * h).ok()?;
    let half = w / 2;
    for row in 0..h {
        let line = &frame.y[row * w..row * w + w];
        let chroma = row / 2 * half;
        let (us, vs) = (frame.u.get(chroma..chroma + half)?, frame.v.get(chroma..chroma + half)?);
        // BT.709 for high definition, BT.601 below, both in limited range.
        let (rv, gu, gv, bu) = if h >= 720 { (459, 55, 136, 541) } else { (409, 100, 208, 516) };
        for (pair, two) in line.chunks(2).enumerate() {
            let at = pair.min(half.saturating_sub(1));
            let (u, v) = (us[at] as i32 - 128, vs[at] as i32 - 128);
            let (r, g, b) = (rv * v + 128, 128 - gu * u - gv * v, bu * u + 128);
            for y in two {
                let y = 298 * (*y as i32 - 16);
                let part = |value: i32| ((y + value) >> 8).clamp(0, 255) as u32;
                pixels.push(0xFF00_0000 | part(r) << 16 | part(g) << 8 | part(b));
            }
        }
    }
    Some(Image { width: w as u32, height: h as u32, pixels })
}

impl Player {
    pub fn new(data: Vec<u8>) -> Result<Self, String> {
        let file = parse_mp4(&data).map_err(String::from)?;
        if file.samples.is_empty() { return Err(String::from("The file has no pictures")); }
        if file.width as usize * file.height as usize > MAX_PIXELS { return Err(String::from("The video is larger than 1920 x 1080")); }
        let scale = file.timescale.max(1) as u64;
        let last = file.samples.iter().map(|sample| sample.pts_ticks).max().unwrap_or(0);
        let step = last / file.samples.len().max(1) as u64;
        let duration = (last + step) * 1000 / scale;
        let mut player = Self {
            data, file, decoder: Decoder::new(), next: 0, ready: Vec::new(), position: 0, duration: duration.max(1),
            playing: false, repeat: false, frame: None,
        };
        player.rewind(0)?;
        player.step()?;
        if player.ready.is_empty() { player.step()?; }
        player.show();
        Ok(player)
    }

    pub fn size(&self) -> (i32, i32) { (self.file.width as i32, self.file.height as i32) }

    pub fn position(&self) -> u64 { self.position.min(self.duration) }

    fn rewind(&mut self, sample: usize) -> Result<(), String> {
        self.decoder = Decoder::new();
        self.decoder.push_parameter_sets(&self.file.sps, &self.file.pps).map_err(String::from)?;
        self.next = sample;
        self.ready.clear();
        Ok(())
    }

    fn time(&self, ticks: u64) -> u64 { ticks * 1000 / self.file.timescale.max(1) as u64 }

    /// Decode one more sample.
    fn step(&mut self) -> Result<(), String> {
        let Some(sample) = self.file.samples.get(self.next).copied() else { return Ok(()); };
        self.next += 1;
        let from = sample.offset as usize;
        let bytes = self.data.get(from..from + sample.size as usize).ok_or_else(|| String::from("The video file is cut off"))?;
        let mut out = Vec::new();
        self.decoder.decode_avcc(bytes, self.file.length_size, &mut out).map_err(String::from)?;
        let time = self.time(sample.pts_ticks);
        for frame in out {
            let at = self.ready.iter().position(|(other, _)| *other > time).unwrap_or(self.ready.len());
            self.ready.insert(at, (time, frame));
        }
        Ok(())
    }

    /// Turn the picture for the current time into pixels.
    fn show(&mut self) -> bool {
        let due = self.ready.iter().take_while(|(time, _)| *time <= self.position).count();
        let index = if due > 0 { due - 1 } else if self.frame.is_none() && !self.ready.is_empty() { 0 } else { return false; };
        let (_, frame) = self.ready.drain(..=index).last().unwrap();
        self.frame = picture(&frame).map(Rc::new);
        true
    }

    /// Move on by `elapsed` milliseconds. True when the picture changed.
    pub fn advance(&mut self, elapsed: u64) -> bool {
        if !self.playing { return false; }
        // Decoding order differs from display order by a few pictures at most.
        const AHEAD: usize = 3;
        let mut decoded = 0;
        while self.next < self.file.samples.len() && self.ready.len() < AHEAD && decoded < 2 {
            if self.step().is_err() { self.playing = false; return true; }
            decoded += 1;
        }
        let wanted = self.position + elapsed;
        // Never run past what is decoded, or the video would jump.
        let limit = if self.next >= self.file.samples.len() { u64::MAX } else { self.ready.last().map_or(self.position, |(time, _)| *time) };
        self.position = wanted.min(limit.max(self.position));
        let changed = self.show();
        if self.position >= self.duration && self.ready.is_empty() {
            if self.repeat && self.rewind(0).is_ok() { self.position = 0; } else { self.position = self.duration; self.playing = false; }
            return true;
        }
        changed
    }

    pub fn toggle(&mut self) {
        if !self.playing && self.position >= self.duration && self.rewind(0).is_ok() { self.position = 0; }
        self.playing = !self.playing;
    }

    /// Go to a time: back to the key picture before it, then forward.
    pub fn seek(&mut self, time: u64) {
        let time = time.min(self.duration.saturating_sub(1));
        let scale = self.file.timescale.max(1) as u64;
        let key = self.file.samples.iter().enumerate().take_while(|(_, sample)| sample.pts_ticks * 1000 / scale <= time)
            .filter(|(_, sample)| sample.keyframe).map(|(index, _)| index).last().unwrap_or(0);
        if self.rewind(key).is_err() { return; }
        self.position = self.time(self.file.samples[key].pts_ticks).min(time);
        self.frame = None;
        if self.step().is_ok() { self.show(); }
    }
}
