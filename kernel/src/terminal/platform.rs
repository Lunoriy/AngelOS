//! ANGEL TERM platform — the terminal window on the compositor.
//!
//! `mod.rs` is the widget itself and has no kernel dependency. This module owns
//! the single instance, the window around it and the console sink.
//!
//! The window is sized from the framebuffer minus a margin and has two
//! compositor surfaces:
//!
//!   * the frame: the border, the body and the title bar with the window title,
//!     painted once and never touched again,
//!   * the terminal: the widget's own surface, placed inside the frame.
//!
//! Boot lines and shell output both come in through [`console_byte`], which
//! `serial::emit_byte` checks before it paints the direct framebuffer console.
//! Once the window exists, every console byte goes into a grid cell, and
//! [`flush`] composes and presents only the damaged rectangle after a batch of
//! output. Nothing here writes the GOP buffer.
//!
//! When the compositor cannot start, [`init`] returns false, no surface is
//! created and the direct console keeps the screen, so the boot still reaches
//! the shell.

use core::fmt;

use super::*;
use crate::gfx;
use crate::gfx::{Rect, Surface};

/// Margin between the framebuffer edge and the window, in pixels.
pub const MARGIN: i32 = gfx::tokens::millimetres_to_px(50);

/// Width of the window border, in pixels.
pub const BORDER: i32 = gfx::tokens::FOCUS_WIDTH;

/// Height of the title bar, in pixels.
pub const TITLE_HEIGHT: i32 = gfx::tokens::FLOAT_TITLE_HEIGHT;

/// Title drawn centred in the title bar.
pub const TITLE: &str = "AngelOS terminal";

/// Z-order of the frame: under the terminal grid, over the desktop.
pub const FRAME_Z: i32 = 19;

/// Z-order of the terminal grid.
pub const WIDGET_Z: i32 = 20;

/// One white accent for the cursor, title text and active border.
pub const ACCENT: u32 = palette::BRIGHT;

/// Corner radius of the window, in pixels. The border follows the same arc, one
/// ring further in, so its width stays `BORDER` all the way round the corner.
/// The inner radius is `WINDOW_RADIUS - BORDER`, which is 12: the same radius
/// the grid uses, and no taller than half the title bar, so the title bar's top
/// corners sit exactly on the body's arc.
pub const WINDOW_RADIUS: i32 = gfx::tokens::FLOAT_RADIUS;

/// Radius of the box blur behind the window, in pixels. The blurred rectangle is
/// the part of the window the frame recomposes, so a keystroke pays for a cell
/// and the first frame pays for the window once. Measured on the host harness
/// (Ryzen 7 3800X, 1280x800 screen): 6.7 ms for the whole 1232x752 window and
/// 1.5 us for one 8x16 cell. The sliding window makes the price independent of
/// the radius, so 8 px costs what 2 px would.
pub const BLUR_RADIUS: i32 = gfx::tokens::BLUR_RADIUS;

/// The grid owns the glass tint. The frame body stays transparent so the tint
/// is applied once over the blurred wallpaper.
pub const FRAME_ALPHA: u8 = 255;
pub const TITLE_ALPHA: u8 = 224;
pub const BODY_ALPHA: u8 = 0;

/// Add an alpha byte to an `0xRRGGBB` colour.
pub const fn with_alpha(color: u32, alpha: u8) -> u32 {
    (color & 0x00FF_FFFF) | ((alpha as u32) << 24)
}

/// Border colour of the window: the accent, at the frame alpha. This is the
/// active frame, which is what the window shows while the shell owns the grid.
pub const FRAME_COLOR: u32 = with_alpha(ACCENT, FRAME_ALPHA);
/// Body colour behind the terminal grid, mostly transparent.
pub const BODY_COLOR: u32 = with_alpha(0x0010_1010, BODY_ALPHA);
/// Title bar colour, more solid than the body.
pub const TITLE_BAR_COLOR: u32 = with_alpha(0x0008_0808, TITLE_ALPHA);
/// Title text colour: the same accent, fully opaque so small glyphs stay crisp.
pub const TITLE_TEXT_COLOR: u32 = ACCENT | 0xFF00_0000;

static mut TERMINAL: Option<Terminal> = None;
static mut FRAME: Option<u32> = None;
static mut SURFACE: Option<u32> = None;
static mut WINDOW: Rect = Rect::EMPTY;
static mut ERROR: &'static str = "not started";
static mut ESCAPE: u8 = 0;
static mut CSI_PARAM: u32 = 0;
static mut CSI_ROW: u32 = 0;

fn state() -> &'static mut Option<Terminal> {
    // SAFETY: written once during boot and afterwards only by the shell thread,
    // the same single-writer rule the compositor follows. No interrupt handler
    // calls in here.
    unsafe { &mut *core::ptr::addr_of_mut!(TERMINAL) }
}

fn frame_id() -> &'static mut Option<u32> {
    // SAFETY: same single writer as `state`.
    unsafe { &mut *core::ptr::addr_of_mut!(FRAME) }
}

fn surface_id() -> &'static mut Option<u32> {
    // SAFETY: same single writer as `state`.
    unsafe { &mut *core::ptr::addr_of_mut!(SURFACE) }
}

fn set_error(message: &'static str) {
    // SAFETY: written during init or by the shell thread, read by the shell.
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(ERROR);
        *slot = message;
    }
}

/// Why the window is not on screen, in one line.
pub fn last_error() -> &'static str {
    // SAFETY: a `&'static str` copy, written by the single writer above.
    unsafe { *core::ptr::addr_of!(ERROR) }
}

/// The live widget, if it was created.
pub fn terminal() -> Option<&'static mut Terminal> {
    state().as_mut()
}

pub fn unbind(compositor: &mut gfx::Compositor) {
    if let Some(frame) = frame_id().take() { compositor.remove_surface(frame); }
    *state() = None;
    *surface_id() = None;
    unsafe { WINDOW = Rect::EMPTY; }
}

/// Window rectangle in screen space, empty before [`init`].
pub fn window() -> Rect {
    // SAFETY: a plain `Copy` read of a value written during boot.
    unsafe { WINDOW }
}

/// Window geometry for a framebuffer: the screen minus the margin on each side.
pub fn window_rect(screen_width: i32, screen_height: i32) -> Rect {
    let width = screen_width - 2 * MARGIN;
    let height = screen_height - 2 * MARGIN;
    if width <= 2 * BORDER || height <= TITLE_HEIGHT + 2 * BORDER {
        return Rect::EMPTY;
    }
    Rect::new(MARGIN, MARGIN, width, height)
}

/// Create the terminal window: the frame surface and the terminal surface.
///
/// The frame is translucent, has rounded corners and asks the compositor for a
/// blurred backdrop. None of that is required: a compositor that cannot blur
/// draws the window sharp, and a machine with no compositor at all keeps the
/// direct console.
///
/// Safe to call twice: the second call does nothing and reports success. Returns
/// false when there is no compositor, when the framebuffer leaves no room for a
/// window, or when the heap refuses the grid or a surface. In that case the
/// console stays direct.
pub fn init() -> bool {
    if terminal().is_some() {
        return true;
    }
    let Some(compositor) = gfx::platform::compositor() else {
        set_error("no compositor to draw on");
        return false;
    };
    let window = window_rect(compositor.width(), compositor.height());
    if window.is_empty() {
        set_error("framebuffer leaves no room for the terminal window");
        return false;
    }
    let content_width = window.width - 2 * BORDER;
    let content_height = window.height - TITLE_HEIGHT - 2 * BORDER;
    // The accent from this module drives the cursor and the selection, so the
    // widget and the chrome cannot drift apart.
    // Keep the glass body transparent while honoring the user's stored opacity.
    let stored = crate::settings::load(&mut crate::settings::FileStore);
    let style = Style { accent: ACCENT, opacity: stored.terminal_opacity(),
        radius: (stored.corners.radius() - BORDER).max(0), ..Style::DEFAULT };
    let Some(mut widget) = Terminal::for_surface(
        content_width,
        content_height,
        DEFAULT_SCROLLBACK_LINES,
        style,
    ) else {
        set_error("terminal grid allocation refused");
        return false;
    };
    // The grid sits in the body, centred on whichever axis has pixels left
    // over from the cell size.
    let grid_x = window.x + BORDER + (content_width - widget.width()) / 2;
    let grid_y = window.y + BORDER + TITLE_HEIGHT + (content_height - widget.height()) / 2;

    let Some(frame) = compositor.add_surface(window.width, window.height) else {
        set_error("window frame surface refused by the compositor");
        return false;
    };
    if let Some(surface) = compositor.surface_mut(frame) {
        surface.x = window.x;
        surface.y = window.y;
        surface.z = FRAME_Z;
        surface.opacity = gfx::OPAQUE;
        // A blur the compositor cannot afford is dropped, not the window: the
        // radius stays and the backdrop is simply sharp.
        surface.set_glass_material();
        paint_chrome(surface);
    }
    let Some(id) = compositor.add_surface(widget.width(), widget.height()) else {
        compositor.remove_surface(frame);
        set_error("terminal surface refused by the compositor");
        return false;
    };
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = grid_x;
        surface.y = grid_y;
        surface.z = WIDGET_Z;
        // The transparency lives in the widget background pixels, so the
        // compositor's whole-surface opacity stays neutral.
        surface.opacity = gfx::OPAQUE;
        widget.redraw(surface);
    }
    // The surface is painted above, so the widget starts with no damage.
    widget.take_damage();
    *state() = Some(widget);
    *frame_id() = Some(frame);
    *surface_id() = Some(id);
    // SAFETY: single boot-time writer of the geometry, like the fields above.
    unsafe {
        WINDOW = window;
    }
    compositor.invalidate_all();
    set_error("ok");
    true
}

/// Bind the shell terminal to a WM tile surface.
pub fn bind_tile(compositor: &mut gfx::Compositor, id: u32, rect: Rect) -> bool {
    if terminal().is_some() { return false; }
    let stored = crate::settings::load(&mut crate::settings::FileStore);
    let style = Style { accent: ACCENT, opacity: stored.terminal_opacity(),
        radius: 0, ..Style::DEFAULT };
    let Some(mut widget) = Terminal::for_surface(rect.width, rect.height,
        DEFAULT_SCROLLBACK_LINES, style) else { return false; };
    let Some(surface) = compositor.surface_mut(id) else { return false; };
    surface.set_blur_radius(BLUR_RADIUS);
    surface.x = rect.x;
    surface.y = rect.y;
    surface.z = 10;
    widget.redraw(surface);
    widget.take_damage();
    *state() = Some(widget);
    *surface_id() = Some(id);
    unsafe { WINDOW = rect; }
    true
}

/// Rebuild the grid after a tile resize, retaining the visible cells.
pub fn relayout_tile(compositor: &mut gfx::Compositor, id: u32, rect: Rect,
    floating: bool) -> bool {
    if *surface_id() != Some(id) { return false; }
    let Some(old) = terminal() else { return false; };
    let radius = if floating { crate::gfx::desktop::corner_setting().radius() } else { 0 };
    if window() == rect && old.style().radius == radius {
        return true;
    }
    let Some(mut next) = old.resized(rect.width, rect.height) else { return false; };
    let mut style = next.style();
    style.radius = radius;
    next.set_style(style);
    let Some(surface) = compositor.surface_mut(id) else { return false; };
    surface.x = rect.x;
    surface.y = rect.y;
    surface.shadow = floating;
    next.redraw(surface);
    if floating && radius == 0 {
        for edge in [Rect::new(0, 0, rect.width, 1),
            Rect::new(0, rect.height - 1, rect.width, 1),
            Rect::new(0, 0, 1, rect.height),
            Rect::new(rect.width - 1, 0, 1, rect.height)] {
            surface.fill_rect(edge, gfx::tokens::FOCUS);
        }
    }
    next.take_damage();
    *state() = Some(next);
    unsafe { WINDOW = rect; }
    true
}

/// Scroll the terminal viewport by `lines` notches and repaint the tile.
/// Positive scrolls back into the scrollback ring, negative returns to live.
pub fn scroll_wheel(lines: i32) -> bool {
    let Some(widget) = terminal() else { return false; };
    if !widget.scroll_view(lines) {
        return false;
    }
    let Some(id) = *surface_id() else { return false; };
    let Some(compositor) = gfx::platform::compositor() else { return false; };
    if let Some(surface) = compositor.surface_mut(id) { widget.redraw(surface); }
    widget.take_damage();
    compositor.frame() > 0
}

/// Repaint the terminal tile after the selection changed.
pub fn redraw_tile() -> bool {
    repaint_tile()
}

pub fn apply_corners(corners: crate::settings::Corners) -> bool {
    let Some(widget) = terminal() else { return false; };
    let mut style = widget.style();
    let floating = crate::gfx::desktop::terminal_floating();
    style.radius = if frame_id().is_some() { (corners.radius() - BORDER).max(0) }
        else if floating { corners.radius() } else { 0 };
    widget.set_style(style);
    if frame_id().is_some() { repaint() } else { repaint_tile() }
}

fn repaint_tile() -> bool {
    let Some(id) = *surface_id() else { return false; };
    let Some(compositor) = gfx::platform::compositor() else { return false; };
    let Some(widget) = terminal() else { return false; };
    if let Some(surface) = compositor.surface_mut(id) { widget.redraw(surface); }
    compositor.frame() > 0
}

/// Fill the border, the body and the title bar, then draw the title.
///
/// Every layer is a rounded rectangle: the outer one is the border, the inset
/// one the body, and the title bar rounds only its top two corners so it stays
/// flush with the body underneath. The three fills are the only place the chrome
/// colours are used.
fn paint_chrome(surface: &mut Surface) {
    let width = surface.width;
    let height = surface.height;
    surface.pixels.fill(0);
    let radius = crate::gfx::desktop::corner_setting().radius().min(width / 2).min(height / 2);
    let inner_radius = (radius - BORDER).max(0);
    surface.fill_round_rect(Rect::new(0, 0, width, height), radius, FRAME_COLOR);
    surface.clear_rect(Rect::new(BORDER, BORDER, width - 2 * BORDER, height - 2 * BORDER));
    surface.fill_round_rect(
        Rect::new(BORDER, BORDER, width - 2 * BORDER, height - 2 * BORDER),
        inner_radius,
        BODY_COLOR,
    );
    surface.clear_rect(Rect::new(BORDER, BORDER, width - 2 * BORDER, TITLE_HEIGHT));
    surface.fill_round_rect_corners(
        Rect::new(BORDER, BORDER, width - 2 * BORDER, TITLE_HEIGHT),
        inner_radius,
        gfx::CORNER_TOP_LEFT | gfx::CORNER_TOP_RIGHT,
        TITLE_BAR_COLOR,
    );
    draw_title(surface);
}

/// Draw the window title centred in the title bar with the anti-aliased UI face.
fn draw_title(surface: &mut Surface) {
    let ui = gfx::font::ui();
    let text_width = ui.text_width(TITLE);
    let x = BORDER + ((surface.width - 2 * BORDER) - text_width) / 2;
    let y = BORDER + (TITLE_HEIGHT - gfx::font::UI_LINE) / 2;
    gfx::font::draw(surface, ui, x, y, TITLE, TITLE_TEXT_COLOR);
}

/// Feed one console byte into the terminal window.
///
/// Returns false when the window does not exist, so the caller keeps the direct
/// console. ANSI colour and cursor sequences are consumed here the same way the
/// direct console consumes them, so a colour code never lands in a cell.
///
/// Three cursor commands are applied rather than dropped, because a full-screen
/// program cannot work without them: `ESC[2J` clears the grid, `ESC[K` erases to
/// the end of the row and `ESC[r;cH` places the cursor. Every other sequence,
/// colours included, is still consumed and ignored.
pub fn console_byte(byte: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    // SAFETY: same single writer as the widget: the boot and shell thread.
    let escape = unsafe { &mut *core::ptr::addr_of_mut!(ESCAPE) };
    let csi = unsafe { &mut *core::ptr::addr_of_mut!(CSI_PARAM) };
    let row = unsafe { &mut *core::ptr::addr_of_mut!(CSI_ROW) };
    match *escape {
        1 => {
            *escape = if byte == b'[' {
                2
            } else if byte == b']' {
                3
            } else {
                0
            };
            return true;
        }
        2 => {
            if byte.is_ascii_digit() {
                *csi = csi.saturating_mul(10).saturating_add((byte - b'0') as u32);
            } else if byte == b';' {
                *row = *csi;
                *csi = 0;
            } else if (0x40..=0x7e).contains(&byte) {
                *escape = 0;
                apply(widget, byte, *row, *csi);
                *row = 0;
                *csi = 0;
            }
            return true;
        }
        3 => {
            if byte == 0x07 {
                *escape = 0;
            }
            return true;
        }
        _ => {}
    }
    if byte == 0x1B {
        *escape = 1;
        *row = 0;
        *csi = 0;
        return true;
    }
    widget.feed(byte);
    // A line end is a natural batch boundary: present it right away.
    if byte == b'\n' {
        show();
    }
    true
}

/// Apply one complete CSI sequence to the grid.
///
/// `first` is the parameter before a `;`, `second` the one after it. A sequence
/// with a single parameter leaves that number in `second`, which is why the
/// row and the column are picked up from either slot.
fn apply(widget: &mut Terminal, final_byte: u8, first: u32, second: u32) {
    let single = if first == 0 { second } else { first };
    match final_byte {
        b'm' => widget.apply_sgr(first, second),
        b'H' | b'f' => {
            let (row, column) = if first == 0 {
                (second, 1)
            } else {
                (first, second)
            };
            let row = row.clamp(1, u16::MAX as u32) as u16;
            let column = column.clamp(1, u16::MAX as u32) as u16;
            widget.move_to(row - 1, column - 1);
        }
        b'J' => {
            // 2 and 3 both mean "blank the whole grid" here.
            if single == 2 || single == 3 {
                widget.clear();
            }
        }
        b'K' => {
            if single == 0 {
                widget.erase_to_end_of_line();
            }
        }
        _ => {}
    }
}

/// Paint the damaged area and present the frame. Returns false when nothing
/// changed, so an idle console costs no bus traffic.
pub fn show() -> bool {
    let Some(compositor) = gfx::platform::compositor() else {
        return false;
    };
    let Some(id) = *surface_id() else {
        return false;
    };
    let Some(widget) = terminal() else {
        return false;
    };
    let damage = widget.take_damage();
    if damage.is_empty() {
        return false;
    }
    if let Some(surface) = compositor.surface_mut(id) {
        widget.paint(surface, damage);
    }
    compositor.frame() > 0
}

/// Present what the console has written since the last frame. This is the batch
/// flush `serial::print_fmt` calls after one formatted write, so typing and
/// scrolling show up without waiting for the next line end.
pub fn flush() -> bool {
    show()
}

/// Put the stored transparency, in percent, into the live widget.
///
/// The value lives in the background pixels of the grid, so the whole surface is
/// painted again. Returns false when the terminal window does not exist; the
/// caller has already saved the value for the next start.
pub fn apply_transparency(percent: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    let opacity = crate::settings::Settings { transparency: percent,
        ..crate::settings::DEFAULT }.terminal_opacity();
    let mut style = widget.style();
    if style.opacity == opacity {
        return true;
    }
    style.opacity = opacity;
    widget.set_style(style);
    repaint();
    true
}

/// Paint the whole window again: the chrome, then the grid. Used after the
/// wallpaper wrote a full frame over the screen below the window.
pub fn repaint() -> bool {
    let Some(compositor) = gfx::platform::compositor() else {
        return false;
    };
    let Some(frame) = *frame_id() else {
        return false;
    };
    let Some(id) = *surface_id() else {
        return false;
    };
    let Some(widget) = terminal() else {
        return false;
    };
    if let Some(surface) = compositor.surface_mut(frame) {
        paint_chrome(surface);
    }
    if let Some(surface) = compositor.surface_mut(id) {
        widget.redraw(surface);
    }
    widget.take_damage();
    compositor.frame() > 0
}

/// Repaint the terminal frame after clearing the welcome screen.
pub fn restore_layout() {
    if let Some(compositor) = gfx::platform::compositor() {
        compositor.invalidate_all();
        let _ = compositor.frame();
    }
}

/// Push one byte into the terminal window and present what it changed.
///
/// This is the call site for the keyboard owner: the ASCII code of the key,
/// 0x0A for Return and 0x08 for Backspace. It returns false when the window does
/// not exist or the byte changed nothing on screen.
pub fn push_key(byte: u8) -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.feed(byte);
    show()
}

/// One cursor blink step: hide the cursor if it is shown, show it if it is
/// hidden, and present exactly the cell it covers.
pub fn blink() -> bool {
    let Some(widget) = terminal() else {
        return false;
    };
    widget.toggle_cursor();
    show()
}

/// Damage the widget reports right now, in its own surface space. Used by a
/// caller that wants to present later instead of inside [`show`].
pub fn damage() -> Rect {
    terminal().map(|widget| widget.damage()).unwrap_or(Rect::EMPTY)
}

/// One line about the window for the boot log: geometry, chrome and the grid.
pub fn window_line(sink: &mut dyn fmt::Write) -> fmt::Result {
    let Some(widget) = terminal() else {
        return writeln!(sink, "[ term ] window      unavailable: {}", last_error());
    };
    let window = window();
    writeln!(
        sink,
        "[ term ] window      '{}' {}x{} at {},{} | border {} px | title bar {} px | grid {}x{} cells",
        TITLE,
        window.width,
        window.height,
        window.x,
        window.y,
        BORDER,
        TITLE_HEIGHT,
        widget.columns(),
        widget.rows()
    )?;
    writeln!(
        sink,
        "[ term ] surface     grid {}x{} px | {} KiB | {} scrollback lines | console text goes to the surface only | damage per frame",
        widget.width(),
        widget.height(),
        widget.bytes() / 1024,
        widget.scrollback_lines()
    )?;
    writeln!(
        sink,
        "[ term ] backdrop    accent {:#010X} | body alpha {} % | title bar {} % | border {} % | radius {} px | blur {} px",
        ACCENT,
        BODY_ALPHA as u32 * 100 / 255,
        TITLE_ALPHA as u32 * 100 / 255,
        FRAME_ALPHA as u32 * 100 / 255,
        WINDOW_RADIUS,
        BLUR_RADIUS
    )
}
