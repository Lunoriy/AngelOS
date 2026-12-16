//! Static monochrome desktop layer.

use super::static_pixel;
use crate::gfx::{self, OPAQUE};

pub const DESKTOP_Z: i32 = i32::MIN;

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
    // Keep the native boot owner visible until the login handoff.
    report.loaded = true;
    report.width = width;
    report.height = height;
    report.note = "static monochrome";
    report
}
