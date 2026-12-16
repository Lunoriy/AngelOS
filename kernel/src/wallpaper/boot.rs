//! Static monochrome desktop layer.

use super::static_pixel;
use crate::gfx::{self, OPAQUE};

pub const DESKTOP_Z: i32 = i32::MIN;
static mut DESKTOP_SURFACE: Option<u32> = None;

fn surface_id() -> Option<u32> {
    // The display owner is the sole writer, as for the compositor itself.
    unsafe { *core::ptr::addr_of!(DESKTOP_SURFACE) }
}

/// Show one validated, opaque grayscale frame behind all desktop surfaces.
/// The caller owns timing and must never call this from an interrupt or decoder.
pub fn present_frame(source_width: u32, source_height: u32, pixels: &[u32]) -> bool {
    if source_width == 0 || source_height == 0 ||
        source_width > super::video::MAX_WIDTH || source_height > super::video::MAX_HEIGHT ||
        source_width.checked_mul(source_height).map(|n| n as usize) != Some(pixels.len()) {
        return false;
    }
    let Some(id) = surface_id() else { return false; };
    let Some(compositor) = gfx::platform::compositor() else { return false; };
    let Some(surface) = compositor.surface_mut(id) else { return false; };
    let width = surface.width as u32;
    let height = surface.height as u32;
    // Cover fit, centred crop. Bounds are checked before indexing either slice.
    let scale_width = (width as u64 * source_height as u64)
        >= (height as u64 * source_width as u64);
    let crop = if scale_width {
        ((source_height as u64 * width as u64 / source_width as u64) as u32 - height) / 2
    } else {
        ((source_width as u64 * height as u64 / source_height as u64) as u32 - width) / 2
    };
    for y in 0..height {
        for x in 0..width {
            let (sx, sy) = if scale_width {
                ((x as u64 * source_width as u64 / width as u64) as u32,
                 ((y + crop) as u64 * source_width as u64 / width as u64) as u32)
            } else {
                (((x + crop) as u64 * source_height as u64 / height as u64) as u32,
                 (y as u64 * source_height as u64 / height as u64) as u32)
            };
            let pixel = pixels[(sy.min(source_height - 1) * source_width
                + sx.min(source_width - 1)) as usize];
            let gray = (54 * ((pixel >> 16) & 255) + 183 * ((pixel >> 8) & 255)
                + 19 * (pixel & 255) + 128) / 256;
            surface.pixels[(y * width + x) as usize] = 0xFF00_0000 | gray << 16 | gray << 8 | gray;
        }
    }
    surface.invalidate_all();
    compositor.frame();
    true
}

/// Restore the static wallpaper after a decoder fault or bad media file.
pub fn restore_static() -> bool {
    let Some(id) = surface_id() else { return false; };
    let Some(compositor) = gfx::platform::compositor() else { return false; };
    let Some(surface) = compositor.surface_mut(id) else { return false; };
    let (width, height) = (surface.width, surface.height);
    for y in 0..height {
        for x in 0..width {
            surface.pixels[y as usize * width as usize + x as usize] =
                static_pixel(x, y, width, height);
        }
    }
    surface.invalidate_all();
    compositor.frame();
    true
}

pub struct Report {
    pub loaded: bool,
    pub width: i32,
    pub height: i32,
    pub note: &'static str,
}

pub fn load() -> Report {
    let mut report = Report {
        loaded: false,
        width: 0,
        height: 0,
        note: "no compositor",
    };
    let Some(compositor) = gfx::platform::compositor() else {
        return report;
    };
    let (width, height) = (compositor.width(), compositor.height());
    let Some(id) = compositor.add_surface(width, height) else {
        report.note = "desktop surface refused";
        return report;
    };
    let Some(surface) = compositor.surface_mut(id) else {
        report.note = "desktop surface missing";
        return report;
    };
    for y in 0..height {
        for x in 0..width {
            surface.pixels[y as usize * width as usize + x as usize] =
                static_pixel(x, y, width, height);
        }
    }
    surface.z = DESKTOP_Z;
    surface.opacity = OPAQUE;
    surface.invalidate_all();
    unsafe { *core::ptr::addr_of_mut!(DESKTOP_SURFACE) = Some(id); }
    compositor.frame();
    report.loaded = true;
    report.width = width;
    report.height = height;
    report.note = "static monochrome";
    report
}
