//! ANGEL WALLPAPER boot — the desktop image, read from the boot volume.
//!
//! The compositor paints one opaque full-screen surface before it blends any
//! window on top. This module fills that surface: it reads `WALL.BMP` from the
//! ESP, decodes it, fits it to the screen and installs it as the desktop layer.
//!
//! Every failure is one log line and the desktop stays the flat background
//! colour: no disk, no ESP, no file, a format the reader does not take, or a
//! refused allocation. Nothing here can stop the boot, and nothing is retried.
//!
//! The ESP read is the installer's own GPT and FAT32 path, so the kernel has one
//! way to open a file on the boot volume, not two.

use alloc::vec::Vec;

use super::{cover_screen, decode_bmp, WALLPAPER_FILE};
use super::static_pixel;
use crate::block;
use crate::gfx::{self, OPAQUE};
use crate::installer::plan::{self, SectorReader};
use crate::settings::{Settings, Wallpaper};

/// Bytes the desktop image may take on the boot volume. A 4096x2304 24-bit BMP
/// is 28 MiB, so this covers every image the reader accepts.
pub const MAX_WALLPAPER_BYTES: usize = 32 * 1024 * 1024;

/// Z-order of the desktop layer. Every window is above it, so no surface has to
/// know that a picture is behind it.
pub const DESKTOP_Z: i32 = i32::MIN;
static mut DESKTOP_SURFACE: Option<u32> = None;

pub(crate) fn surface_id() -> Option<u32> {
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

/// What boot did with the desktop image. One line of this goes to the log.
pub struct Report {
    /// True when the image is the desktop layer now.
    pub loaded: bool,
    /// Source image size in pixels; zero when nothing was decoded.
    pub width: i32,
    pub height: i32,
    /// Bytes read from the boot volume.
    pub bytes: usize,
    /// `ok`, or why the flat background colour is still on screen.
    pub note: &'static str,
}

/// The one desktop surface. It is created the first time a desktop is installed
/// and then reused, so switching the wallpaper never adds a surface.
static mut DESKTOP: Option<u32> = None;

fn desktop_id() -> Option<u32> {
    // SAFETY: written once when the desktop is installed, read afterwards on
    // the same shell thread.
    unsafe { *core::ptr::addr_of!(DESKTOP) }
}

fn set_desktop(id: u32) {
    // SAFETY: single writer, the shell thread that owns the compositor.
    unsafe {
        *core::ptr::addr_of_mut!(DESKTOP) = Some(id);
        *core::ptr::addr_of_mut!(DESKTOP_SURFACE) = Some(id);
    }
}

/// Install the static monochrome backdrop when the boot image is unavailable.
/// The boot-image path remains available for user-selected wallpapers.
fn static_fallback(mut report: Report, compositor: &mut gfx::Compositor) -> Report {
    let (width, height) = (compositor.width(), compositor.height());
    let id = match desktop_id() {
        Some(id) => id,
        None => {
            let Some(id) = compositor.add_surface(width, height) else {
                report.note = "desktop surface refused";
                return report;
            };
            set_desktop(id);
            compositor.set_opaque_backdrop(id);
            id
        }
    };
    let Some(surface) = compositor.surface_mut(id) else {
        report.note = "desktop surface missing";
        return report;
    };
    if surface.pixels.len() != (width as usize).saturating_mul(height as usize) {
        report.note = "desktop surface has the wrong size";
        return report;
    }
    for y in 0..height {
        for x in 0..width {
            surface.pixels[y as usize * width as usize + x as usize] =
                super::static_pixel(x, y, width, height);
        }
    }
    surface.x = 0;
    surface.y = 0;
    surface.z = DESKTOP_Z;
    surface.opacity = OPAQUE;
    surface.invalidate_all();
    compositor.invalidate_all();
    unsafe { *core::ptr::addr_of_mut!(DESKTOP_SURFACE) = Some(id); }
    // Keep the native boot owner visible until the login handoff.
    report.loaded = true;
    report.width = width;
    report.height = height;
    report.note = "static monochrome";
    report
}

/// Sector reader over the AHCI disk, the same read-only path the GPT parser
/// uses. It never writes.
struct DiskReader;

impl SectorReader for DiskReader {
    fn read(&mut self, lba: u64, out: &mut [u8; plan::SECTOR_BYTES]) -> bool {
        block::read_sector(block::boot_device(), lba, out)
    }
}

/// Read one file from the ESP: GPT, then the FAT32 volume, then the short name.
/// `None` at the first field that is missing or out of bounds.
pub(crate) fn boot_volume_file(path: &str) -> Option<Vec<u8>> {
    boot_volume_file_mode(path, false)
}

/// Like [`boot_volume_file`], but also accepts a bare FAT or MBR volume at
/// LBA 0. Development runs attach the ESP as a directory without a GPT disk;
/// `play` needs to find its WAV there without changing the boot wallpaper path.
pub(crate) fn boot_volume_file_any(path: &str) -> Option<Vec<u8>> {
    boot_volume_file_mode(path, true)
}

fn boot_volume_file_mode(path: &str, allow_bare_fat: bool) -> Option<Vec<u8>> {
    let mut reader = DiskReader;
    let mut bpb = [0u8; plan::SECTOR_BYTES];
    let mut header = [0u8; plan::SECTOR_BYTES];
    let mut volume = None;
    if reader.read(1, &mut header) && &header[0..8] == b"EFI PART" {
        let mut table = Vec::new();
        if table.try_reserve_exact(plan::GPT_TABLE_BYTES).is_err() {
            return None;
        }
        table.resize(plan::GPT_TABLE_BYTES, 0u8);
        let mut ok = true;
        for sector in 0..plan::GPT_TABLE_SECTORS {
            let mut data = [0u8; plan::SECTOR_BYTES];
            if !reader.read(2 + sector as u64, &mut data) {
                ok = false;
                break;
            }
            let offset = sector * plan::SECTOR_BYTES;
            table[offset..offset + plan::SECTOR_BYTES].copy_from_slice(&data);
        }
        if ok {
            if let Ok(esp) = plan::esp_partition(&header, &table) {
                if reader.read(esp.first_lba, &mut bpb) {
                    volume = plan::parse_fat(&bpb, esp.first_lba);
                }
            }
        }
    }
    // A directory-backed ESP in development runs has no GPT partition table:
    // the FAT volume starts at LBA 0. Fall back to that layout so the boot
    // volume file reader works there too.
    if allow_bare_fat && volume.is_none() && reader.read(0, &mut bpb) {
        volume = plan::parse_fat(&bpb, 0);
        // Some virtual drives expose an MBR with one FAT partition.
        let mut slot = 0;
        while volume.is_none() && slot < 4 {
            let entry = 446 + slot * 16;
            let kind = bpb[entry + 4];
            if kind != 0 && kind != 0xEE {
                let start = u32::from_le_bytes([
                    bpb[entry + 8], bpb[entry + 9], bpb[entry + 10], bpb[entry + 11],
                ]) as u64;
                let mut part = [0u8; plan::SECTOR_BYTES];
                if start != 0 && reader.read(start, &mut part) {
                    if let Some(found) = plan::parse_fat(&part, start) {
                        bpb = part;
                        volume = Some(found);
                    }
                }
            }
            slot += 1;
        }
    }
    let volume = volume?;
    let entry = plan::open_path(&volume, &mut reader, path)?;
    if entry.size == 0 || entry.size as usize > MAX_WALLPAPER_BYTES {
        return None;
    }
    let mut data = Vec::new();
    if data.try_reserve_exact(entry.size as usize).is_err() {
        return None;
    }
    data.resize(entry.size as usize, 0u8);
    plan::read_file(&volume, &mut reader, &entry, &mut data).ok()?;
    Some(data)
}

/// Install the desktop layer: read `WALL.BMP`, decode it, fit it to the screen,
/// put it on one opaque full-screen surface and present one complete frame.
///
/// Call it once the disk and the GPT are readable. That frame is the only
/// full-screen paint: afterwards the layer is rewritten only where a window
/// damages the screen, which is what the blur behind the window reads.
pub fn load() -> Report {
    let mut report = Report {
        loaded: false,
        width: 0,
        height: 0,
        bytes: 0,
        note: "not started",
    };
    let Some(compositor) = gfx::platform::compositor() else {
        report.note = "no compositor";
        return report;
    };
    let Some(bytes) = boot_volume_file(WALLPAPER_FILE) else {
        report.note = "not on the boot volume";
        return static_fallback(report, compositor);
    };
    install_bytes(bytes, report, compositor, true)
}

fn install_bytes(bytes: Vec<u8>, mut report: Report, compositor: &mut gfx::Compositor,
    fallback: bool) -> Report {
    report.bytes = bytes.len();
    let bitmap = match decode_bmp(&bytes) {
        Ok(bitmap) => bitmap,
        Err(error) => {
            report.note = error.message();
            return if fallback { static_fallback(report, compositor) } else { report };
        }
    };
    report.width = bitmap.width;
    report.height = bitmap.height;
    let (screen_width, screen_height) = (compositor.width(), compositor.height());
    let Some(screen) = cover_screen(&bitmap, screen_width, screen_height) else {
        report.note = "image could not be fitted to the screen";
        return if fallback { static_fallback(report, compositor) } else { report };
    };
    let id = match desktop_id() {
        Some(id) => id,
        None => {
            let Some(id) = compositor.add_surface(screen_width, screen_height) else {
                report.note = "desktop surface refused";
                return report;
            };
            set_desktop(id);
            compositor.set_opaque_backdrop(id);
            id
        }
    };
    let Some(surface) = compositor.surface_mut(id) else {
        report.note = "desktop surface missing";
        return report;
    };
    if surface.pixels.len() != screen.len() {
        report.note = "desktop surface has the wrong size";
        return report;
    }
    surface.pixels.copy_from_slice(&screen);
    surface.x = 0;
    surface.y = 0;
    surface.z = DESKTOP_Z;
    surface.opacity = OPAQUE;
    surface.invalidate_all();
    compositor.invalidate_all();
    compositor.frame();
    report.loaded = true;
    report.note = "ok";
    report
}

fn load_path(path: &str) -> Report {
    let mut report = Report { loaded: false, width: 0, height: 0, bytes: 0, note: "image path missing" };
    let Some(compositor) = gfx::platform::compositor() else { report.note = "no compositor"; return report; };
    if path.is_empty() { return report; }
    let Ok(bytes) = crate::vfs::read_file_as(path, crate::users::shell_credentials()) else {
        report.note = "image could not be read";
        return report;
    };
    if bytes.is_empty() || bytes.len() > MAX_WALLPAPER_BYTES {
        report.note = "image size unsupported";
        return report;
    }
    install_bytes(bytes, report, compositor, false)
}

/// Apply the wallpaper the settings window chose.
///
/// `BootImage` reads `WALL.BMP` again, so a wallpaper that failed at boot has a
/// second chance; `Solid` fills the desktop layer with the compositor
/// background and presents it, so the change is visible at once.
pub fn apply(settings: &Settings) -> &'static str {
    match settings.wallpaper {
        Wallpaper::BootImage => {
            let report = load();
            if report.note == "ok" {
                "wallpaper: WALL.BMP"
            } else {
                report.note
            }
        }
        Wallpaper::Solid => solid(),
        Wallpaper::Gradient => gradient(settings.gradient_start, settings.gradient_end, settings.gradient_vertical),
        Wallpaper::Image => {
            let report = load_path(settings.image_path.as_str());
            if report.loaded { "custom BMP image" } else { report.note }
        }
    }
}

fn gradient(start: u8, end: u8, vertical: bool) -> &'static str {
    let Some(compositor) = gfx::platform::compositor() else { return "no compositor"; };
    let (width, height) = (compositor.width(), compositor.height());
    let id = match desktop_id() {
        Some(id) => id,
        None => { let Some(id) = compositor.add_surface(width, height) else { return "desktop surface refused"; }; set_desktop(id); compositor.set_opaque_backdrop(id); id }
    };
    let Some(surface) = compositor.surface_mut(id) else { return "desktop surface missing"; };
    if surface.pixels.len() != (width as usize).saturating_mul(height as usize) {
        return "desktop surface has the wrong size";
    }
    let span = if vertical { height } else { width }.saturating_sub(1).max(1);
    for y in 0..height {
        for x in 0..width {
            let pos = if vertical { y } else { x };
            // Work in 1/64 steps and round with an 8x8 ordered pattern, so a
            // dark gradient shows no bands.
            let fine = start as i64 * 64 + (end as i64 - start as i64) * 64 * pos as i64 / span as i64;
            let gray = ((fine + super::DITHER[(y & 7) as usize][(x & 7) as usize] as i64) / 64).clamp(0, 255) as u32;
            surface.pixels[y as usize * width as usize + x as usize] =
                0xFF00_0000 | gray << 16 | gray << 8 | gray;
        }
    }
    surface.x = 0; surface.y = 0; surface.z = DESKTOP_Z; surface.opacity = OPAQUE;
    surface.invalidate_all();
    compositor.frame();
    "gradient background"
}

/// Flat desktop: one opaque surface in the compositor background colour.
fn solid() -> &'static str {
    let Some(compositor) = gfx::platform::compositor() else {
        return "no compositor";
    };
    let (width, height) = (compositor.width(), compositor.height());
    let id = match desktop_id() {
        Some(id) => id,
        None => {
            let Some(id) = compositor.add_surface(width, height) else {
                return "desktop surface refused";
            };
            set_desktop(id);
            compositor.set_opaque_backdrop(id);
            id
        }
    };
    let Some(surface) = compositor.surface_mut(id) else {
        return "desktop surface missing";
    };
    if surface.pixels.len() != (width as usize).saturating_mul(height as usize) {
        return "desktop surface has the wrong size";
    }
    surface.pixels.fill(gfx::BACKGROUND);
    surface.x = 0;
    surface.y = 0;
    surface.z = DESKTOP_Z;
    surface.opacity = OPAQUE;
    surface.invalidate_all();
    compositor.invalidate_all();
    compositor.frame();
    "solid background"
}
