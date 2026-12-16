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
pub const PANEL_RADIUS: i32 = tokens::FLOAT_RADIUS;

/// The window the boot frame presents: a border, a title bar and a body.
pub const WINDOW_RECT: Rect = Rect::new(96, 96, 360, 224);
/// Width of the window border, in pixels.
pub const WINDOW_BORDER: i32 = tokens::FOCUS_WIDTH;
/// Height of the title bar, in pixels.
pub const TITLE_HEIGHT: i32 = tokens::FLOAT_TITLE_HEIGHT;
/// Title drawn centred in the title bar.
pub const WINDOW_TITLE: &str = "AngelOS!";
/// Border colour of the boot window.
pub const WINDOW_FRAME_COLOR: u32 = tokens::FOCUS;
/// Body colour of the boot window.
pub const WINDOW_BODY_COLOR: u32 = tokens::GLASS_TINT;
/// Title bar colour of the boot window.
pub const TITLE_BAR_COLOR: u32 = 0xFF30_3030;
/// Title text colour.
pub const TITLE_TEXT_COLOR: u32 = 0xFFFF_FFFF;
pub const SHELL_BACKGROUND: u32 = 0xFF08_0808;
pub const SHELL_PANEL: u32 = 0x8030_3030;

/// Cell of the small title font, in pixels.
const GLYPH_WIDTH: i32 = 5;
const GLYPH_HEIGHT: i32 = 7;
/// The title is drawn at 2x, so one glyph is 10x14 pixels.
const GLYPH_SCALE: i32 = 2;

static mut COMPOSITOR: Option<Compositor> = None;
static mut PANEL: Option<u32> = None;
static mut WINDOW: Option<u32> = None;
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

fn window_id() -> Option<u32> {
    // SAFETY: written at most once during boot, read afterwards.
    unsafe { *core::ptr::addr_of!(WINDOW) }
}

fn set_window(id: u32) {
    // SAFETY: single boot-time writer.
    unsafe {
        *core::ptr::addr_of_mut!(WINDOW) = Some(id);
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
    if screen.format > 2 || (screen.format == 2 && !valid_pixel_mask(screen.mask)) {
        set_error("GOP pixel format is not supported by the compositor");
        return false;
    }
    let Some(mut compositor) = Compositor::new(
        screen.width as i32,
        screen.height as i32,
        SHELL_BACKGROUND,
    ) else {
        set_error("back buffer allocation refused");
        return false;
    };
    compositor.attach(Framebuffer {
        base: screen.base,
        stride: screen.stride as i32,
        format: screen.format,
        mask: screen.mask,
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
        surface.set_glass_material();
        surface.x = PANEL_RECT.x;
        surface.y = PANEL_RECT.y;
        surface.fill_round_rect(
            Rect::new(0, 0, PANEL_RECT.width, PANEL_RECT.height),
            PANEL_RADIUS,
            SHELL_PANEL,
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

/// Move the cursor and present the resulting damage.
///
/// `input.rs` calls this for the movement every mouse report adds up to; `gfx
/// move` still drives it as a test hook. Nothing is presented before a frame
/// has reached the screen, so a mouse that moves on a machine where the
/// compositor never took the display cannot paint the desktop over the boot
/// log.
pub fn move_cursor(dx: i32, dy: i32) -> Option<(Rect, i64, i64)> {
    let compositor = compositor()?;
    if !compositor.move_cursor(dx, dy) {
        return None;
    }
    let damage = compositor.cursor_damage();
    let composed = compositor.compose();
    let on_screen = compositor.stats().presented_pixels > 0;
    let presented = if composed > 0 && on_screen {
        compositor.present()
    } else {
        0
    };
    Some((damage, composed, presented))
}

/// Cursor position in screen pixels, or `None` when the compositor never
/// started. The click report uses it.
pub fn cursor() -> Option<(i32, i32)> {
    compositor().map(|compositor| compositor.cursor())
}

/// Rows of the 5x7 title font. Only the characters the title needs are here;
/// anything else draws nothing, which is the same rule the console font uses.
fn glyph_rows(byte: u8) -> Option<[u8; 7]> {
    let rows = match byte {
        b'A' => [0b0_1110, 0b1_0001, 0b1_0001, 0b1_1111, 0b1_0001, 0b1_0001, 0b1_0001],
        b'n' => [0b0_0000, 0b0_0000, 0b1_0110, 0b1_1001, 0b1_0001, 0b1_0001, 0b1_0001],
        b'g' => [0b0_0000, 0b0_1111, 0b1_0001, 0b1_0001, 0b0_1111, 0b0_0001, 0b0_1110],
        b'e' => [0b0_0000, 0b0_1110, 0b1_0001, 0b1_1111, 0b1_0000, 0b1_0001, 0b0_1110],
        b'l' => [0b0_1100, 0b0_0100, 0b0_0100, 0b0_0100, 0b0_0100, 0b0_0100, 0b0_1110],
        b'O' => [0b0_1110, 0b1_0001, 0b1_0001, 0b1_0001, 0b1_0001, 0b1_0001, 0b0_1110],
        b'S' => [0b0_1111, 0b1_0000, 0b1_0000, 0b0_1110, 0b0_0001, 0b0_0001, 0b1_1110],
        b'!' => [0b0_0100, 0b0_0100, 0b0_0100, 0b0_0100, 0b0_0100, 0b0_0000, 0b0_0100],
        _ => return None,
    };
    Some(rows)
}

/// Draw the window title into the surface, one scaled glyph at a time.
fn draw_title(surface: &mut Surface) {
    let advance = (GLYPH_WIDTH + 1) * GLYPH_SCALE;
    let text_width = WINDOW_TITLE.len() as i32 * advance - GLYPH_SCALE;
    let inner_width = surface.width - 2 * WINDOW_BORDER;
    let mut x = WINDOW_BORDER + (inner_width - text_width) / 2;
    let y = WINDOW_BORDER + (TITLE_HEIGHT - GLYPH_HEIGHT * GLYPH_SCALE) / 2;
    for byte in WINDOW_TITLE.bytes() {
        if let Some(rows) = glyph_rows(byte) {
            for (row, bits) in rows.iter().enumerate() {
                for column in 0..GLYPH_WIDTH {
                    // Bit 4 is the leftmost column of a 5-pixel cell.
                    if bits & (0x10 >> column) == 0 {
                        continue;
                    }
                    for dy in 0..GLYPH_SCALE {
                        for dx in 0..GLYPH_SCALE {
                            surface.put(
                                x + column * GLYPH_SCALE + dx,
                                y + row as i32 * GLYPH_SCALE + dy,
                                TITLE_TEXT_COLOR,
                            );
                        }
                    }
                }
            }
        }
        x += advance;
    }
}

/// Create the boot window surface: border, title bar, body and title text.
fn ensure_window(compositor: &mut Compositor) -> bool {
    if window_id().is_some() {
        return true;
    }
    let Some(id) = compositor.add_surface(WINDOW_RECT.width, WINDOW_RECT.height) else {
        return false;
    };
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = WINDOW_RECT.x;
        surface.y = WINDOW_RECT.y;
        surface.z = 20;
        surface.opacity = OPAQUE;
        surface.fill_round_rect(
            Rect::new(0, 0, WINDOW_RECT.width, WINDOW_RECT.height),
            tokens::FLOAT_RADIUS,
            WINDOW_FRAME_COLOR,
        );
        let body = Rect::new(
            WINDOW_BORDER,
            WINDOW_BORDER,
            WINDOW_RECT.width - 2 * WINDOW_BORDER,
            WINDOW_RECT.height - 2 * WINDOW_BORDER,
        );
        surface.clear_rect(body);
        surface.fill_round_rect(
            body,
            tokens::FLOAT_RADIUS - WINDOW_BORDER,
            WINDOW_BODY_COLOR,
        );
        let title = Rect::new(WINDOW_BORDER, WINDOW_BORDER, body.width, TITLE_HEIGHT);
        surface.clear_rect(title);
        surface.fill_round_rect_corners(title, tokens::FLOAT_RADIUS - WINDOW_BORDER,
            CORNER_TOP_LEFT | CORNER_TOP_RIGHT, TITLE_BAR_COLOR);
        draw_title(surface);
    }
    set_window(id);
    true
}

/// What composing the boot window into the back buffer measured.
pub struct BootFrame {
    pub composed: i64,
    pub compose_us: u64,
    pub surfaces: usize,
}

/// Draw the boot window and compose it into the back buffer.
///
/// The frame is not presented here: the caller prints its log lines first, and
/// then calls [`present_boot_frame`], so the frame is the last thing written to
/// the display.
pub fn compose_boot_frame() -> Option<BootFrame> {
    let compositor = compositor()?;
    if !ensure_window(compositor) {
        set_error("window surface not allocated");
        return None;
    }
    compositor.invalidate_all();
    let composed = compositor.compose();
    if composed == 0 {
        set_error("boot window composed no pixels");
        return None;
    }
    let frame = BootFrame {
        composed,
        compose_us: compositor.stats().compose_us_last,
        surfaces: compositor.surfaces().len(),
    };
    set_error("ok");
    Some(frame)
}

/// Present the composed boot window frame. Returns (pixels, rectangles, us).
pub fn present_boot_frame() -> Option<(i64, u64, u64)> {
    let compositor = compositor()?;
    let before = compositor.stats();
    let presented = compositor.present();
    if presented == 0 {
        set_error("boot frame presented no pixels");
        return None;
    }
    let stats = compositor.stats();
    Some((
        presented,
        stats.rects_presented - before.rects_presented,
        stats.present_us_last,
    ))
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
    Some(decode_scanout(target, raw))
}

// ---------------------------------------------------------------------------
// Live window layer
// ---------------------------------------------------------------------------

static mut WINDOW_MANAGER: Option<windows::WindowManager> = None;
static mut WINDOWS_PRESENTED: bool = false;

fn window_manager() -> &'static mut Option<windows::WindowManager> {
    // SAFETY: single writer, the boot/shell thread, like the compositor state.
    unsafe { &mut *core::ptr::addr_of_mut!(WINDOW_MANAGER) }
}

fn ensure_manager() -> &'static mut windows::WindowManager {
    let slot = window_manager();
    if slot.is_none() {
        *slot = Some(windows::WindowManager::new());
    }
    // SAFETY: just ensured Some above.
    slot.as_mut().expect("window manager")
}

fn windows_presented() -> bool {
    // SAFETY: single writer, the boot/shell thread.
    unsafe { WINDOWS_PRESENTED }
}

fn mark_windows_presented() {
    // SAFETY: single writer, the boot/shell thread.
    unsafe {
        WINDOWS_PRESENTED = true;
    }
}

/// Compose and present the window layer. The first present repaints the whole
/// screen so nothing from the console or a previous mode stays visible.
fn present_windows() -> i64 {
    let Some(compositor) = compositor() else {
        return 0;
    };
    if !windows_presented() {
        compositor.invalidate_all();
        mark_windows_presented();
    }
    compositor.frame()
}

/// Print one serial line with every window title colour read back from the
/// presented framebuffer, proving which title bar is accent and which are grey.
fn log_windows(action: &str) {
    let Some(manager) = window_manager().as_ref() else {
        return;
    };
    crate::kprint!("[gfx] windows    {}", action);
    match manager.active().and_then(|id| manager.window(id)) {
        Some(window) => crate::kprint!(" | active '{}'", window.title),
        None => crate::kprint!(" | active none"),
    }
    for window in manager.windows() {
        let (x, y) = window.title_probe();
        let rgb = pixel(x, y).unwrap_or(0) & 0x00FF_FFFF;
        crate::kprint!(
            " | {} @{},{} title #{:06X}{}",
            window.title,
            x,
            y,
            rgb,
            if window.active { " (active)" } else { "" }
        );
    }
    crate::kprintln!();
}

/// Open a window in the live compositor. The first window or call also presents
/// the layer; return `None` when there is no compositor or the surface is
/// refused.
pub fn window_open(title: &str, rect: Rect) -> Option<u32> {
    let compositor = compositor()?;
    let manager = ensure_manager();
    let id = manager.open(compositor, title, rect)?;
    present_windows();
    log_windows("open");
    Some(id)
}

/// Close one live window by id. Only the window is removed; its owner is not
/// touched.
pub fn window_close(id: u32) -> bool {
    let Some(compositor) = compositor() else {
        return false;
    };
    let manager = ensure_manager();
    if !manager.close(compositor, id) {
        return false;
    }
    present_windows();
    log_windows("close");
    true
}

/// Close the focused window, if any. Used by the keyboard shortcut Alt+F4.
pub fn window_close_active() -> bool {
    let Some(id) = window_manager().as_ref().and_then(|manager| manager.active()) else {
        return false;
    };
    window_close(id)
}

/// Give one live window focus, e.g. from a program that already knows its id.
pub fn window_focus(id: u32) -> bool {
    let Some(compositor) = compositor() else {
        return false;
    };
    let manager = ensure_manager();
    if !manager.focus(compositor, id) {
        return false;
    }
    present_windows();
    log_windows("focus");
    true
}

/// Alt+Tab or Shift+Alt+Tab in the live layer. With no window it does nothing.
pub fn window_alt_tab(backwards: bool) -> Option<u32> {
    let compositor = compositor()?;
    let manager = ensure_manager();
    let id = manager.focus_next(compositor, backwards)?;
    present_windows();
    log_windows(if backwards {"shift+alt+tab"} else {"alt+tab"});
    Some(id)
}

/// A mouse click at screen coordinates. The window layer decides whether the
/// click lands on a close box, on another window or on the desktop.
pub fn window_pointer_click(x: i32, y: i32) {
    let Some(compositor) = compositor() else {
        return;
    };
    let manager = ensure_manager();
    let result = manager.click(compositor, x, y);
    if result == windows::ClickResult::Ignored {
        return;
    }
    present_windows();
    let action = match result {
        windows::ClickResult::Focused(id) => alloc::format!("click {},{} -> focus #{}", x, y, id),
        windows::ClickResult::Closed(id) => alloc::format!("click {},{} -> close #{}", x, y, id),
        windows::ClickResult::Ignored => return,
    };
    log_windows(&action);
}

/// Test hook for the boot proof: open one of three cascaded windows on a slot
/// from 1 to 3. The program opening a window uses `window_open` instead.
pub fn open_demo_window(index: u32) -> Option<u32> {
    let compositor = compositor()?;
    let screen = compositor.bounds();
    let min_width = windows::MIN_WIDTH;
    let min_height = windows::MIN_HEIGHT;
    let width = (screen.width * 3 / 8)
        .clamp(min_width, 480)
        .min(screen.width.max(min_width));
    let height = (screen.height * 3 / 8)
        .clamp(min_height, 300)
        .min(screen.height.max(min_height));
    let base_x = ((screen.width - width) / 4).max(0);
    let base_y = ((screen.height - height) / 4).max(0);
    let slot = index.clamp(1, 3) as i32 - 1;
    let offset = 44;
    let x = (base_x + slot * offset).min((screen.width - width).max(0));
    let y = (base_y + slot * offset).min((screen.height - height).max(0));
    let title = match index {
        1 => "Window 1",
        2 => "Window 2",
        3 => "Window 3",
        _ => "Window",
    };
    window_open(title, Rect::new(x, y, width, height))
}
