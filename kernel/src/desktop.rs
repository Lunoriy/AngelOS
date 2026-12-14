//! ANGEL DESKTOP — the layer behind every window.
//!
//! The desktop is a source of pixels, not a wallpaper file. A caller hands it a
//! frame — RGBA8, its own width and height, scaled to the screen by the
//! compositor — with [`Desktop::set_frame`]. That is the whole interface a video
//! decoder needs, and it is the interface an MP4 background would use: one
//! decoded frame per tick, exactly like any other surface.
//!
//! There is no H.264 decoder in this tree, so the default source is a slow
//! procedural gradient: integer only, calm, two waves that drift across the
//! screen. It is a placeholder with no pretence of being video — a decoder
//! replaces it by calling `set_frame`, and nothing else in the compositor
//! changes.
//!
//! The module is pure: no framebuffer, no allocator, no kernel call, so
//! `tests/windows.rs` drives it on the host.

/// A decoded frame: RGBA8, row-major, no padding between rows.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    pub rgba: &'a [u8],
    pub width: u32,
    pub height: u32,
}

impl<'a> Frame<'a> {
    /// Colour at a source pixel as `0x00RRGGBB`. Odd frames are clamped inside
    /// the frame instead of wrapping, so a stale cursor cannot sample a pixel
    /// from the opposite edge.
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        let x = x.min(self.width.saturating_sub(1));
        let y = y.min(self.height.saturating_sub(1));
        let index = ((y as usize * self.width as usize) + x as usize) * 4;
        let red = self.rgba[index] as u32;
        let green = self.rgba[index + 1] as u32;
        let blue = self.rgba[index + 2] as u32;
        // The frame is opaque on the desktop: alpha of a background has nothing
        // to blend with, so it is ignored here and the compositor draws the
        // result as an opaque pixel.
        (red << 16) | (green << 8) | blue
    }
}

/// Which source the desktop currently paints.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    /// A frame handed in by a decoder.
    Frame,
    /// The built-in drifting gradient.
    Gradient,
}

/// The desktop layer.
pub struct Desktop<'a> {
    frame: Option<Frame<'a>>,
    phase: i32,
    width: u32,
    height: u32,
}

/// Full turn of the gradient in pixels per axis, chosen so the waves cross the
/// screen slowly at any resolution up to 1920 wide.
const RAMP_X: i32 = 640;
const RAMP_Y: i32 = 480;

impl<'a> Desktop<'a> {
    pub const fn new(width: u32, height: u32) -> Desktop<'a> {
        Desktop { frame: None, phase: 0, width, height }
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn source(&self) -> Source {
        match self.frame {
            Some(_) => Source::Frame,
            None => Source::Gradient,
        }
    }

    pub fn frame_dimensions(&self) -> Option<(u32, u32)> {
        self.frame.map(|frame| (frame.width, frame.height))
    }

    /// Install a decoded frame. The length must be exactly `width * height * 4`;
    /// a mismatched buffer is refused and the current source keeps painting,
    /// because a half-written frame would show as torn pixels.
    pub fn set_frame(&mut self, rgba: &'a [u8], width: u32, height: u32) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        let expected = width as u64 * height as u64 * 4;
        if rgba.len() as u64 != expected {
            return false;
        }
        self.frame = Some(Frame { rgba, width, height });
        true
    }

    /// Drop the frame and fall back to the gradient.
    pub fn clear_frame(&mut self) {
        self.frame = None;
    }

    /// One tick of the placeholder source. A real frame does not need a tick,
    /// so the phase only moves while the gradient is what the user sees.
    pub fn tick(&mut self) {
        if self.frame.is_some() {
            return;
        }
        self.phase = self.phase.wrapping_add(1);
    }

    pub fn phase(&self) -> i32 {
        self.phase
    }

    /// Colour at a screen pixel as `0x00RRGGBB`. A frame is scaled to the screen
    /// with nearest-neighbour sampling: no filter, no cache, one read per pixel.
    pub fn pixel(&self, x: u32, y: u32) -> u32 {
        if let Some(frame) = self.frame {
            let source_x = (x as u64 * frame.width as u64 / self.width.max(1) as u64) as u32;
            let source_y = (y as u64 * frame.height as u64 / self.height.max(1) as u64) as u32;
            return frame.pixel(source_x, source_y);
        }
        self.gradient(x, y)
    }

    /// A dark blue-grey that breathes instead of moving in a straight line.
    fn gradient(&self, x: u32, y: u32) -> u32 {
        let phase = self.phase;
        let wave_x = ramp(x as i32 * 2 + phase, RAMP_X);
        let wave_y = ramp(y as i32 * 3 - phase, RAMP_Y);
        let red = 12 + wave_x * 10 / 255;
        let green = 16 + wave_y * 14 / 255;
        let blue = 28 + (wave_x + wave_y) * 18 / 510;
        (red << 16) | (green << 8) | blue
    }
}

/// Triangle wave: `position` folded into `0..=255` over a period of `period`.
/// Integer only and exact at both ends, which is all the placeholder needs.
fn ramp(position: i32, period: i32) -> u32 {
    let half = period / 2;
    let position = position.rem_euclid(period);
    let folded = if position < half { position } else { period - position };
    (folded as u32 * 255) / half as u32
}
