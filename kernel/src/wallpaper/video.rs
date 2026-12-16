//! Bounded handoff between an isolated decoder and the display owner.
//! This module accepts complete frames only. It never parses a media file.

use alloc::vec::Vec;

pub const MAX_WIDTH: u32 = 1280;
pub const MAX_HEIGHT: u32 = 800;
pub const MAX_FPS: u32 = 30;
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
pub const VIDEO_BUDGET_BYTES: usize = 24 * 1024 * 1024;
const MAX_PENDING: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoError {
    UnsupportedCodec,
    MalformedFrame,
    TooLarge,
    LowMemory,
    TimestampOrder,
}

impl VideoError {
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsupportedCodec => "unsupported video codec",
            Self::MalformedFrame => "malformed decoded frame",
            Self::TooLarge => "video exceeds size or rate limit",
            Self::LowMemory => "video buffer budget exhausted",
            Self::TimestampOrder => "video timestamps out of order",
        }
    }
}

/// Only the target codec is eligible for decode. This is a contract check for
/// the producer; it does not claim that an H.264 decoder exists in the kernel.
pub fn validate_stream(codec: &[u8; 4], profile: u8, width: u32,
    height: u32, fps: u32, file_bytes: u64) -> Result<(), VideoError> {
    if codec != b"avc1" || profile != 66 { return Err(VideoError::UnsupportedCodec); }
    if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT
        || fps == 0 || fps > MAX_FPS || file_bytes > MAX_FILE_BYTES {
        return Err(VideoError::TooLarge);
    }
    Ok(())
}

struct Frame {
    pts_ms: u64,
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct VideoStats {
    pub accepted: u64,
    pub presented: u64,
    pub dropped: u64,
    pub rejected: u64,
    pub buffered_bytes: usize,
}

/// The display thread alone owns this queue. Decoder output arrives through a
/// checked copy; no pointer into decoder memory survives a submission.
pub struct VideoQueue {
    pending: Vec<Frame>,
    max_bytes: usize,
    stats: VideoStats,
    paused_at: Option<u64>,
    paused_total: u64,
    last_pts: Option<u64>,
}

impl VideoQueue {
    pub fn new(available_bytes: usize) -> Self {
        Self { pending: Vec::new(), max_bytes: available_bytes.min(VIDEO_BUDGET_BYTES),
            stats: VideoStats::default(), paused_at: None, paused_total: 0,
            last_pts: None }
    }

    pub fn stats(&self) -> VideoStats { self.stats }

    pub fn paused(&self) -> bool { self.paused_at.is_some() }

    pub fn pause(&mut self, now_ms: u64) {
        if self.paused_at.is_none() { self.paused_at = Some(now_ms); }
    }

    pub fn resume(&mut self, now_ms: u64) {
        if let Some(at) = self.paused_at.take() {
            self.paused_total = self.paused_total.saturating_add(now_ms.saturating_sub(at));
        }
    }

    pub fn media_time(&self, now_ms: u64) -> u64 {
        self.paused_at.unwrap_or(now_ms).saturating_sub(self.paused_total)
    }

    /// Submit an opaque ARGB frame. RGB is converted to grayscale on copy.
    /// On memory pressure, the existing displayed frame remains untouched.
    pub fn submit(&mut self, width: u32, height: u32, pts_ms: u64,
        pixels: &[u32]) -> Result<(), VideoError> {
        let count = width.checked_mul(height).map(|n| n as usize)
            .ok_or(VideoError::MalformedFrame)?;
        if width == 0 || height == 0 || width > MAX_WIDTH || height > MAX_HEIGHT
            || count != pixels.len() {
            self.stats.rejected += 1;
            return Err(VideoError::MalformedFrame);
        }
        if self.last_pts.is_some_and(|old| pts_ms <= old) {
            self.stats.rejected += 1;
            return Err(VideoError::TimestampOrder);
        }
        let bytes = count.checked_mul(4).ok_or(VideoError::MalformedFrame)?;
        if bytes > self.max_bytes {
            self.stats.rejected += 1;
            return Err(VideoError::LowMemory);
        }
        // Release stale buffers before reserving the next one, so even the
        // transient peak stays inside the video budget.
        while self.pending.len() >= MAX_PENDING ||
            self.stats.buffered_bytes.saturating_add(bytes) > self.max_bytes {
            let removed = self.pending.remove(0);
            self.stats.buffered_bytes -= removed.pixels.len() * 4;
            self.stats.dropped += 1;
        }
        if self.pending.try_reserve(1).is_err() {
            self.stats.rejected += 1;
            return Err(VideoError::LowMemory);
        }
        let mut copy = Vec::new();
        if copy.try_reserve_exact(count).is_err() {
            self.stats.rejected += 1;
            return Err(VideoError::LowMemory);
        }
        for &pixel in pixels {
            let red = (pixel >> 16) & 255;
            let green = (pixel >> 8) & 255;
            let blue = pixel & 255;
            let gray = (54 * red + 183 * green + 19 * blue + 128) / 256;
            copy.push(0xFF00_0000 | gray << 16 | gray << 8 | gray);
        }
        self.pending.push(Frame { pts_ms, width, height, pixels: copy });
        self.stats.buffered_bytes += bytes;
        self.stats.accepted += 1;
        self.last_pts = Some(pts_ms);
        Ok(())
    }

    /// Present the newest due frame; old due frames count as dropped. No frame
    /// is ever waited for, so input and the compositor can keep running.
    pub fn take_due(&mut self, now_ms: u64) -> Option<(u32, u32, Vec<u32>)> {
        if self.paused() { return None; }
        let media_time = self.media_time(now_ms);
        let due = self.pending.iter().rposition(|frame| frame.pts_ms <= media_time)?;
        for _ in 0..due {
            let removed = self.pending.remove(0);
            self.stats.buffered_bytes -= removed.pixels.len() * 4;
            self.stats.dropped += 1;
        }
        let frame = self.pending.remove(0);
        self.stats.buffered_bytes -= frame.pixels.len() * 4;
        self.stats.presented += 1;
        Some((frame.width, frame.height, frame.pixels))
    }

    pub fn stop(&mut self) {
        self.pending.clear();
        self.stats.buffered_bytes = 0;
        self.last_pts = None;
    }
}
