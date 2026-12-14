//! ANGEL GFX platform — the one live compositor and its boot frame.
//!
//! The core in `gfx/mod.rs` is host-testable and knows nothing about the
//! kernel. This module owns the single instance, the framebuffer target and
//! the panel the first frame is built from.

use super::*;
use crate::splash;


/// Panel geometry, in screen pixels.
pub const PANEL_RECT: Rect = Rect::new(32, 32, 320, 200);
/// Corner radius of the panel.
pub const PANEL_RADIUS: i32 = 24;

static mut COMPOSITOR: Option<Compositor> = None;
static mut PANEL: Option<u32> = None;
static mut ERROR: &'static str = "not started";

fn panel_id() -> Option<u32> {
    // SAFETY: written at most once during boot, read afterwards.
    unsafe { *core::ptr::addr_of!(PANEL) }
}

fn set_panel(id: u32) {
    // SAFETY: single boot-time writer.
    unsafe {
        *core::ptr::addr_of_mut!(PANEL) = Some(id);
    }
}

fn state() -> &'static mut Option<Compositor> {
    // SAFETY: the compositor is created once during boot and afterwards
    // only the shell thread touches it. Interrupt handlers never call here,
    // the same rule the framebuffer console follows.
    unsafe { &mut *core::ptr::addr_of_mut!(COMPOSITOR) }
}

pub fn last_error() -> &'static str {
    // SAFETY: written during boot, read by the shell; a &'static str copy.
    unsafe { *core::ptr::addr_of!(ERROR) }
}

pub fn compositor() -> Option<&'static mut Compositor> {
    state().as_mut()
}

/// Allocate the back buffer for the current framebuffer geometry.
pub fn init() -> bool {
    let screen = splash::info();
    if !screen.valid || screen.base == 0 || screen.width == 0 || screen.height == 0 {
        set_error("no framebuffer geometry");
        return false;
    }
    if screen.format > 1 {
        set_error("GOP bitmask pixel format is not supported by the compositor");
        return false;
    }
    let Some(mut compositor) = Compositor::new(
        screen.width as i32,
        screen.height as i32,
        BACKGROUND,
    ) else {
        set_error("back buffer allocation refused");
        return false;
    };
    compositor.attach(Framebuffer {
        base: screen.base,
        stride: screen.stride as i32,
        format: screen.format,
    });
    set_tsc_hz(crate::cpu::info().tsc_hz);
    let cursor_x = (screen.width as i32 / 2 - 6).max(0);
    let cursor_y = (screen.height as i32 / 2 - 9).max(0);
    if compositor.add_cursor(cursor_x, cursor_y).is_none() {
        set_error("cursor surface not allocated");
        return false;
    }
    *state() = Some(compositor);
    set_error("ok");
    true
}

fn set_error(message: &'static str) {
    // SAFETY: single writer during boot, before any shell command runs.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(ERROR);
        *slot = message;
    }
}

/// Add the rounded, half-transparent panel the first frame is built from.
fn ensure_panel(compositor: &mut Compositor) -> bool {
    if panel_id().is_some() {
        return true;
    }
    let Some(id) = compositor.add_surface(PANEL_RECT.width, PANEL_RECT.height) else {
        return false;
    };
    if let Some(surface) = compositor.surface_mut(id) {
        surface.z = 10;
        surface.opacity = OPAQUE;
        surface.x = PANEL_RECT.x;
        surface.y = PANEL_RECT.y;
        surface.fill_round_rect(
            Rect::new(0, 0, PANEL_RECT.width, PANEL_RECT.height),
            PANEL_RADIUS,
            PANEL_COLOR,
        );
    }
    set_panel(id);
    true
}

/// Compose the first frame and measure it, without presenting it.
///
/// The frame stays in the back buffer: the boot console still owns the
/// screen, so nothing is pushed to the framebuffer until a caller presents a
/// frame with [`demo`]. The damage list is reset afterwards, so that first
/// present is a complete frame and not a fragment of the one composed here.
pub fn first_frame() -> Option<u64> {
    let compositor = compositor()?;
    if !ensure_panel(compositor) {
        return None;
    }
    if compositor.compose() == 0 {
        return None;
    }
    let micros = compositor.stats().compose_us_last;
    compositor.invalidate_all();
    Some(micros)
}

/// Build the first real composition and present it: the desktop background
/// colour, one rounded and half-transparent panel over it, the cursor on
/// top. The background is the composite base and costs no surface of its
/// own, so the demo holds two surfaces: the panel and the cursor.
pub fn demo() -> bool {
    let Some(compositor) = compositor() else {
        return false;
    };
    if !ensure_panel(compositor) {
        return false;
    }
    compositor.frame() > 0
}

/// Move the cursor and present the resulting damage. This is the test hook
/// the shell drives until a pointer driver exists.
pub fn move_cursor(dx: i32, dy: i32) -> Option<(Rect, i64, i64)> {
    let compositor = compositor()?;
    if !compositor.move_cursor(dx, dy) {
        return None;
    }
    let damage = compositor.cursor_damage();
    let composed = compositor.compose();
    let presented = if composed > 0 { compositor.present() } else { 0 };
    Some((damage, composed, presented))
}

/// Read the presented pixel back from the framebuffer, decoded to
/// `0x00RRGGBB`, so a test can compare it with the composed value.
pub fn pixel(x: i32, y: i32) -> Option<u32> {
    let compositor = compositor()?;
    let target = compositor.target()?;
    if x < 0 || y < 0 || x >= compositor.width() || y >= compositor.height() {
        return None;
    }
    let address = target.base + (y as u64 * target.stride as u64 + x as u64) * 4;
    // SAFETY: the coordinates are inside the validated GOP surface.
    let raw = unsafe { core::ptr::read_volatile(address as *const u32) };
    Some(decode_pixel(target.format, raw))
}
