//! Shared controls: every panel, menu and window app draws with these, so a
//! button looks and measures the same everywhere.

use super::font::{self, Font};
use super::icons::{self, Icon};
use super::{tokens, Rect, Surface};

/// How a control is drawn right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// A quiet raised surface.
    Normal,
    /// The control the keyboard is on.
    Focused,
    /// Switched on, or the primary action: white with dark ink.
    Active,
    /// Needs a second click; outlined.
    Armed,
}

impl Look {
    pub fn ink(self) -> u32 {
        if self == Look::Active { tokens::BASE } else { tokens::PRIMARY }
    }

    pub fn quiet_ink(self) -> u32 {
        if self == Look::Active { 0xFF40_4040 } else { tokens::SECONDARY }
    }
}

/// Outline of a rounded rectangle, one pixel wide.
pub fn outline(surface: &mut Surface, rect: Rect, radius: i32, color: u32) {
    let clip = Rect::new(0, 0, surface.width, surface.height).intersect(&rect);
    for y in clip.y..clip.bottom() {
        let edge_row = y < rect.y + radius.max(1) || y >= rect.bottom() - radius.max(1);
        let mut x = clip.x;
        while x < clip.right() {
            if !edge_row && x > rect.x && x < rect.right() - 1 {
                x = rect.right() - 1;
                continue;
            }
            let outer = super::round_rect_coverage(x, y, rect.x, rect.y, rect.right(), rect.bottom(),
                radius, super::CORNER_ALL);
            let inner = super::round_rect_coverage(x, y, rect.x + 1, rect.y + 1, rect.right() - 1,
                rect.bottom() - 1, (radius - 1).max(0), super::CORNER_ALL);
            let coverage = outer.saturating_sub(inner) * (color >> 24) / 255;
            if coverage > 0 {
                let index = y as usize * surface.width as usize + x as usize;
                surface.pixels[index] = font::blend_ink(surface.pixels[index], color, coverage as u8);
            }
            x += 1;
        }
    }
    surface.invalidate(clip);
}

/// The frosted sheet behind a popup or dialog: tint, hairline and top light.
pub fn sheet(surface: &mut Surface, radius: i32) {
    let area = Rect::new(0, 0, surface.width, surface.height);
    surface.pixels.fill(0);
    surface.fill_round_rect(area, radius, tokens::GLASS_TINT);
    outline(surface, area, radius, tokens::HAIRLINE);
    surface.fill_rect(Rect::new(radius, 0, area.width - 2 * radius, 1), tokens::HIGHLIGHT);
}

/// A raised card.
pub fn card(surface: &mut Surface, rect: Rect, look: Look) {
    let radius = tokens::CARD_RADIUS.min(rect.height / 2);
    match look {
        Look::Active => { surface.fill_round_rect(rect, radius, tokens::PRIMARY); }
        Look::Normal => { surface.fill_round_rect(rect, radius, tokens::CARD); }
        Look::Focused => {
            surface.fill_round_rect(rect, radius, tokens::CARD_HIGH);
            outline(surface, rect, radius, tokens::SECONDARY);
        }
        Look::Armed => {
            surface.fill_round_rect(rect, radius, tokens::CARD_HIGH);
            outline(surface, rect, radius, tokens::FOCUS);
        }
    }
}

/// Text centred on both axes.
pub fn label(surface: &mut Surface, face: Font, rect: Rect, text: &str, color: u32) {
    font::draw_centred(surface, face, rect.x, rect.right(), rect.y + (rect.height - face.height) / 2, text, color);
}

/// Text left-aligned inside a rectangle, centred vertically and shortened.
pub fn line(surface: &mut Surface, face: Font, rect: Rect, text: &str, color: u32) {
    let text = font::fit(face, text, rect.width);
    font::draw(surface, face, rect.x, rect.y + (rect.height - face.height) / 2, &text, color);
}

/// A text button.
pub fn button(surface: &mut Surface, rect: Rect, text: &str, look: Look) {
    card(surface, rect, look);
    label(surface, font::ui(), rect, text, look.ink());
}

/// A button with an icon and, when there is room, a label to its right.
pub fn icon_button(surface: &mut Surface, rect: Rect, icon: Icon, text: &str, look: Look) {
    card(surface, rect, look);
    let face = font::ui();
    let size = 18.min(rect.height - 8);
    if text.is_empty() {
        icons::centred(surface, icon, rect, size, look.ink());
        return;
    }
    let total = size + 8 + face.text_width(text);
    let x = rect.x + (rect.width - total) / 2;
    icons::draw(surface, icon, x, rect.y + (rect.height - size) / 2, size, look.ink());
    font::draw(surface, face, x + size + 8, rect.y + (rect.height - face.height) / 2, text, look.ink());
}

/// Width of a switch, in pixels. Its height is 24.
pub const SWITCH_WIDTH: i32 = 44;

/// An on/off switch.
pub fn switch(surface: &mut Surface, x: i32, y: i32, on: bool) {
    let track = Rect::new(x, y, SWITCH_WIDTH, 24);
    surface.fill_round_rect(track, 12, if on { tokens::PRIMARY } else { tokens::TRACK });
    let knob = if on { track.right() - 21 } else { track.x + 3 };
    surface.fill_round_rect(Rect::new(knob, y + 3, 18, 18), 9,
        if on { tokens::BASE } else { tokens::SECONDARY });
}

/// A slider track with a knob; `value` is 0..=100.
pub fn slider(surface: &mut Surface, rect: Rect, value: i32, enabled: bool) {
    let value = value.clamp(0, 100);
    let middle = rect.y + rect.height / 2;
    let track = Rect::new(rect.x, middle - 3, rect.width, 6);
    surface.fill_round_rect(track, 3, tokens::TRACK);
    let ink = if enabled { tokens::PRIMARY } else { tokens::DISABLED };
    let at = rect.width * value / 100;
    if at >= 6 {
        surface.fill_round_rect(Rect::new(rect.x, middle - 3, at, 6), 3, ink);
    }
    let knob = (rect.x + at - 8).clamp(rect.x, rect.right() - 16);
    surface.fill_round_rect(Rect::new(knob, middle - 8, 16, 16), 8, ink);
}

/// Value of a slider for a pointer position.
pub fn slider_value(rect: Rect, x: i32) -> i32 {
    ((x - rect.x) * 100 / rect.width.max(1)).clamp(0, 100)
}

/// A plain progress bar; `value` out of `total`.
pub fn meter(surface: &mut Surface, rect: Rect, value: u64, total: u64) {
    let radius = rect.height / 2;
    surface.fill_round_rect(rect, radius, tokens::TRACK);
    if total > 0 {
        let fill = (rect.width as u64 * value.min(total) / total) as i32;
        if fill > 0 {
            surface.fill_round_rect(Rect::new(rect.x, rect.y, fill.max(rect.height), rect.height),
                radius, tokens::PRIMARY);
        }
    }
}

/// A small rounded tag; returns its width.
pub fn pill(surface: &mut Surface, right: i32, y: i32, text: &str, ink: u32) -> i32 {
    let face = font::small();
    let width = face.text_width(text) + 20;
    let rect = Rect::new(right - width, y, width, 24);
    surface.fill_round_rect(rect, 12, tokens::TRACK);
    label(surface, face, rect, text, ink);
    width
}

/// A one-line text field with a caret at its end.
pub fn field(surface: &mut Surface, rect: Rect, icon: Option<Icon>, text: &str, hint: &str, focused: bool) {
    surface.fill_round_rect(rect, 8, tokens::FIELD);
    outline(surface, rect, 8, if focused { tokens::SECONDARY } else { tokens::HAIRLINE });
    let mut x = rect.x + 12;
    if let Some(icon) = icon {
        icons::draw(surface, icon, x, rect.y + (rect.height - 16) / 2, 16, tokens::SECONDARY);
        x += 26;
    }
    let face = font::ui();
    let y = rect.y + (rect.height - face.height) / 2;
    let clip = Rect::new(x, rect.y, (rect.right() - 12 - x).max(0), rect.height);
    // Keep the end of a long value visible, because that is where typing is.
    let shift = (face.text_width(text) + 3 - clip.width).max(0);
    if text.is_empty() {
        font::draw_clipped(surface, face, x + 4, y, hint, tokens::DISABLED, clip);
    }
    font::draw_clipped(surface, face, x - shift, y, text, tokens::PRIMARY, clip);
    if focused {
        let caret = x - shift + face.text_width(text) + 1;
        surface.fill_rect(Rect::new(caret, rect.y + 8, 2, rect.height - 16), tokens::FOCUS);
    }
}

/// A scroll thumb on the right edge of a list. Nothing is drawn when all fits.
pub fn scrollbar(surface: &mut Surface, rect: Rect, first: usize, shown: usize, total: usize) {
    if total <= shown || total == 0 {
        return;
    }
    let height = (rect.height as i64 * shown as i64 / total as i64).max(24) as i32;
    let travel = (rect.height - height).max(0) as i64;
    let y = rect.y + (travel * first as i64 / (total - shown).max(1) as i64) as i32;
    surface.fill_round_rect(Rect::new(rect.right() - 6, y, 4, height), 2, tokens::TRACK_HIGH);
}

/// A filled line chart of the newest samples, right-aligned; samples are 0..=100.
pub fn graph(surface: &mut Surface, rect: Rect, samples: &[u8], capacity: usize) {
    surface.fill_round_rect(rect, 8, tokens::FIELD);
    for step in 1..4 {
        surface.fill_rect(Rect::new(rect.x + 1, rect.y + rect.height * step / 4, rect.width - 2, 1), tokens::GRID);
    }
    let inner = Rect::new(rect.x + 4, rect.y + 6, rect.width - 8, rect.height - 12);
    if samples.len() >= 2 && capacity >= 2 && inner.width > 1 && inner.height > 1 {
        // Heights in 1/16 pixel, interpolated between two samples.
        let missing = (capacity - samples.len().min(capacity)) as i64;
        let height_at = |column: i32| -> Option<i32> {
            let position = column as i64 * (capacity as i64 - 1) * 256 / (inner.width as i64 - 1)
                - missing * 256;
            if position < 0 { return None; }
            let index = ((position / 256) as usize).min(samples.len() - 1);
            let next = (index + 1).min(samples.len() - 1);
            let part = position % 256;
            let value = samples[index] as i64 * (256 - part) + samples[next] as i64 * part;
            Some((value * inner.height as i64 * 16 / 25600) as i32)
        };
        for column in 0..inner.width {
            let Some(level) = height_at(column) else { continue; };
            let near = height_at((column + 1).min(inner.width - 1)).unwrap_or(level);
            let (low, high) = (level.min(near), level.max(near) + 24);
            let x = inner.x + column;
            for row in 0..inner.height {
                // Distance of this pixel's middle from the bottom, 1/16 pixel.
                let at = (inner.height - row) * 16 - 8;
                let ink = if at < low {
                    (18 + 40 * at / low.max(1)) as u32
                } else if at <= high {
                    255
                } else if at - high < 16 {
                    (255 - (at - high) * 16).max(0) as u32
                } else {
                    continue;
                };
                let index = (inner.y + row) as usize * surface.width as usize + x as usize;
                surface.pixels[index] = font::blend_ink(surface.pixels[index], tokens::PRIMARY, ink as u8);
            }
        }
    }
    outline(surface, rect, 8, tokens::HAIRLINE);
}
