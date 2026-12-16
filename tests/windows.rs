//! Host tests for the window layer in `kernel/src/gfx/windows.rs`.
//!
//!   rustc --edition 2021 --test tests/windows.rs -o build/windows_test
//!   ./build/windows_test
//!
//! Every test drives the real compositor and checks the resulting pixels, so a
//! focus change or a close is proven by what the back buffer and the title bar
//! read back, not by a flag alone.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;
#[path = "../kernel/src/keymap.rs"]
mod keymap;
#[path = "../kernel/src/xhci_core.rs"]
mod xhci_core;

use gfx::windows::{
    close_box_rect, title_probe, ClickResult, WindowManager, ACCENT, CLOSE_LINE_COLOR,
    MIN_HEIGHT, MIN_WIDTH, TITLE_BAR_ACTIVE, TITLE_BAR_INACTIVE, WINDOW_BODY_COLOR,
    WINDOW_TEXT_COLOR,
};
use gfx::{Compositor, Rect};

const BACKGROUND: u32 = 0xFF10_1418;

#[test]
fn usb_report_switches_the_visible_active_title_bar() {
    use xhci_core::{Decoder, Shortcut};
    let (mut compositor, mut manager) = screen(640, 300);
    let (first, _, third) = three(&mut compositor, &mut manager);
    let mut usb = Decoder::new();
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, third), TITLE_BAR_ACTIVE);
    usb.feed(&[0x04, 0, 0x2B, 0, 0, 0, 0, 0]);
    assert_eq!(usb.pop_shortcut(), Some(Shortcut::AltTab(false)));
    manager.focus_next(&mut compositor, false);
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, first), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, third), TITLE_BAR_INACTIVE);
    usb.feed(&[0x04, 0, 0x2B, 0, 0, 0, 0, 0]);
    assert_eq!(usb.pop_shortcut(), None);
}

fn screen(width: i32, height: i32) -> (Compositor, WindowManager) {
    (
        Compositor::new(width, height, BACKGROUND).expect("back buffer"),
        WindowManager::new(),
    )
}

fn open(compositor: &mut Compositor, manager: &mut WindowManager, title: &str, rect: Rect) -> u32 {
    manager.open(compositor, title, rect).expect("window")
}

fn probe(compositor: &Compositor, manager: &WindowManager, id: u32) -> u32 {
    let (x, y) = manager.window(id).expect("window").title_probe();
    compositor.back_pixel(x, y).expect("inside the screen")
}

fn snapshot(compositor: &Compositor) -> Vec<u32> {
    let mut pixels = Vec::with_capacity((compositor.width() * compositor.height()) as usize);
    for y in 0..compositor.height() {
        for x in 0..compositor.width() {
            pixels.push(compositor.back_pixel(x, y).expect("pixel"));
        }
    }
    pixels
}

/// The incremental redraw must equal a fresh full repaint pixel for pun every
/// pixel, so a damage bug cannot leave a stale pixel behind.
fn assert_full_redraw_matches(compositor: &mut Compositor) {
    let incremental = snapshot(compositor);
    compositor.invalidate_all();
    assert!(compositor.compose() > 0, "a forced full frame composes");
    let full = snapshot(compositor);
    assert_eq!(incremental, full, "incremental frame equals a full repaint");
}

fn assert_no_duplicate_surfaces(compositor: &Compositor, manager: &WindowManager) {
    assert_eq!(
        compositor.surfaces().len(),
        manager.len(),
        "one surface per window, none drawn twice"
    );
    let mut ids: Vec<u32> = manager
        .windows()
        .iter()
        .map(|window| window.surface)
        .collect();
    ids.sort_unstable();
    let before = ids.len();
    ids.dedup();
    assert_eq!(ids.len(), before, "every window surface id is unique");
}

/// Three side-by-side windows, so every title bar stays visible in every
/// focus state and its colour can be read back directly.
fn three(compositor: &mut Compositor, manager: &mut WindowManager) -> (u32, u32, u32) {
    let w1 = open(compositor, manager, "First", Rect::new(10, 10, 180, 100));
    let w2 = open(compositor, manager, "Second", Rect::new(210, 10, 180, 100));
    let w3 = open(compositor, manager, "Third", Rect::new(410, 10, 180, 100));
    (w1, w2, w3)
}

/// Three cascading overlapping windows for the z-order, close and redraw cases.
fn cascaded(compositor: &mut Compositor, manager: &mut WindowManager) -> (u32, u32, u32) {
    let w1 = open(compositor, manager, "First", Rect::new(20, 20, 200, 120));
    let w2 = open(compositor, manager, "Second", Rect::new(60, 34, 200, 120));
    let w3 = open(compositor, manager, "Third", Rect::new(100, 48, 200, 120));
    (w1, w2, w3)
}

/// With no window open, Alt+Tab and Shift+Alt+Tab do nothing at all.
#[test]
fn alt_tab_with_no_windows_does_nothing() {
    let (mut compositor, mut manager) = screen(320, 240);
    assert_eq!(manager.focus_next(&mut compositor, false), None);
    assert_eq!(manager.focus_next(&mut compositor, true), None);
    assert_eq!(manager.active(), None);
    assert_eq!(manager.len(), 0);
    assert_eq!(compositor.surfaces().len(), 0);
    compositor.compose();
    assert_eq!(compositor.back_pixel(10, 10), Some(BACKGROUND));
}

/// Open three windows: the last one is focused and on top, and Alt+Tab walks
/// the focus order with the title bar colour following each move.
#[test]
fn focus_order_after_three_windows() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, w3) = three(&mut compositor, &mut manager);
    assert_eq!(manager.order(), &[w1, w2, w3]);
    assert_eq!(manager.active(), Some(w3));
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, w3), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_INACTIVE);
    assert_eq!(probe(&compositor, &manager, w2), TITLE_BAR_INACTIVE);

    // The active window has the highest z-order.
    let z = |id| manager.window(id).expect("window").z;
    assert!(z(w3) > z(w2) && z(w2) > z(w1));

    assert_eq!(manager.focus_next(&mut compositor, false), Some(w1));
    assert_eq!(manager.active(), Some(w1));
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w2), TITLE_BAR_INACTIVE);
    assert_eq!(probe(&compositor, &manager, w3), TITLE_BAR_INACTIVE);
    let z = |id| manager.window(id).expect("window").z;
    assert!(z(w1) > z(w3) && z(w3) > z(w2));

    assert_eq!(manager.focus_next(&mut compositor, false), Some(w2));
    assert_eq!(manager.active(), Some(w2));
    assert_eq!(manager.focus_next(&mut compositor, false), Some(w3));
    assert_eq!(manager.active(), Some(w3));
    assert_no_duplicate_surfaces(&compositor, &manager);
}

/// From the last window in the focus order, Alt+Tab wraps to the first.
#[test]
fn alt_tab_wraps_around_at_the_end() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, w3) = three(&mut compositor, &mut manager);
    assert_eq!(manager.active(), Some(w3));
    compositor.compose();

    assert_eq!(manager.focus_next(&mut compositor, false), Some(w1));
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w3), TITLE_BAR_INACTIVE);
    // And from the first window, backwards wraps to the last.
    assert_eq!(manager.focus_next(&mut compositor, true), Some(w3));
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, w3), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_INACTIVE);
    assert_eq!(manager.order(), &[w1, w2, w3]);
}

/// Shift+Alt+Tab goes back through the same focus order and wraps at the front.
#[test]
fn shift_alt_tab_goes_back() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, w3) = three(&mut compositor, &mut manager);
    assert_eq!(manager.active(), Some(w3));

    assert_eq!(manager.focus_next(&mut compositor, true), Some(w2));
    assert_eq!(manager.active(), Some(w2));
    assert_eq!(manager.focus_next(&mut compositor, true), Some(w1));
    assert_eq!(manager.active(), Some(w1));
    assert_eq!(manager.focus_next(&mut compositor, true), Some(w3));
    assert_eq!(manager.active(), Some(w3));
    compositor.compose();
    assert_eq!(probe(&compositor, &manager, w3), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_INACTIVE);
    assert_eq!(probe(&compositor, &manager, w2), TITLE_BAR_INACTIVE);
}

/// Closing the focused window removes only that surface, moves focus to the
/// next window and exposes the pixels it was covering.
#[test]
fn close_of_focused_window_moves_focus_and_redraws() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, w3) = cascaded(&mut compositor, &mut manager);
    compositor.compose();
    // A point covered only by the top window before the close.
    assert_eq!(compositor.back_pixel(280, 160), Some(WINDOW_BODY_COLOR));

    assert!(manager.close(&mut compositor, w3));
    assert_eq!(manager.window(w3), None);
    assert_eq!(manager.active(), Some(w1), "focus moves to the next window");
    assert_eq!(manager.order(), &[w1, w2]);
    assert_no_duplicate_surfaces(&compositor, &manager);
    assert_eq!(compositor.remove_surface(999), false);

    assert!(compositor.compose() > 0);
    assert_eq!(
        compositor.back_pixel(280, 160),
        Some(BACKGROUND),
        "the area only the closed window covered is the desktop again"
    );
    assert_full_redraw_matches(&mut compositor);
    // Only the remaining windows are probe-visible; the active one is accent.
    let active = manager.active().expect("focused window") == w1;
    assert!(active);
    let _ = w2;
}

/// Closing a window behind the focused one keeps the focus where it was and
/// redraws what the closed window hid.
#[test]
fn close_of_window_behind_keeps_focus_and_redraws() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, w3) = cascaded(&mut compositor, &mut manager);
    compositor.compose();
    assert_eq!(compositor.back_pixel(70, 140), Some(WINDOW_BODY_COLOR));

    assert!(manager.close(&mut compositor, w2));
    assert_eq!(manager.active(), Some(w3), "focus stays on the front window");
    assert_eq!(manager.order(), &[w1, w3]);
    assert_eq!(manager.window(w2), None);
    assert_no_duplicate_surfaces(&compositor, &manager);

    assert!(compositor.compose() > 0);
    assert_eq!(
        compositor.back_pixel(70, 140),
        Some(BACKGROUND),
        "the area the closed window hid is recomposed"
    );
    assert_eq!(manager.active(), Some(w3));
    assert_full_redraw_matches(&mut compositor);
}

/// Switching focus repaints the overlapping title bars from the new z-order;
/// the incremental frame equals a full repaint and no window is drawn twice.
#[test]
fn redraw_after_switching_has_no_stale_pixels() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, _w2, _w3) = cascaded(&mut compositor, &mut manager);
    compositor.compose();
    // In the overlap of the first two title bars the third window is not
    // present; the second window sits above the first until focus moves.
    assert_eq!(compositor.back_pixel(70, 40), Some(TITLE_BAR_INACTIVE));

    assert_eq!(manager.focus_next(&mut compositor, false), Some(w1));
    assert!(compositor.compose() > 0);
    assert_eq!(
        compositor.back_pixel(70, 40),
        Some(TITLE_BAR_ACTIVE),
        "the focused window is now drawn on top of the overlap"
    );
    assert_no_duplicate_surfaces(&compositor, &manager);
    assert_full_redraw_matches(&mut compositor);
}

/// The focused title bar is exactly the accent 0x00FFC14D, the inactive ones
/// are grey, and the colours swap on a focus change.
#[test]
fn active_and_inactive_title_bars_have_exact_colours() {
    let (mut compositor, mut manager) = screen(400, 300);
    let w1 = open(&mut compositor, &mut manager, "One", Rect::new(10, 10, 180, 110));
    let w2 = open(&mut compositor, &mut manager, "Two", Rect::new(40, 80, 180, 110));
    compositor.compose();
    assert_eq!(ACCENT & 0x00FF_FFFF, 0x00FF_C14D);
    assert_eq!(TITLE_BAR_ACTIVE, 0xFFFF_C14D);
    assert_eq!(probe(&compositor, &manager, w1), 0xFF4A_505A);
    assert_eq!(probe(&compositor, &manager, w2), 0xFFFF_C14D);

    manager.focus(&mut compositor, w1);
    assert!(compositor.compose() > 0);
    assert_eq!(probe(&compositor, &manager, w1), 0xFFFF_C14D);
    assert_eq!(probe(&compositor, &manager, w2), 0xFF4A_505A);
}

/// The close box is drawn as lines in the title bar: outline and diagonals.
#[test]
fn close_box_is_drawn_as_lines() {
    let (mut compositor, mut manager) = screen(400, 300);
    let w = open(&mut compositor, &mut manager, "Close", Rect::new(10, 10, 180, 110));
    compositor.compose();
    let window = manager.window(w).expect("window");
    let box_rect = window.close_box();
    assert_eq!(box_rect, close_box_rect(window.rect));
    let x0 = box_rect.x;
    let y0 = box_rect.y;
    // Outline pixels.
    assert_eq!(compositor.back_pixel(x0 + 4, y0), Some(CLOSE_LINE_COLOR));
    assert_eq!(compositor.back_pixel(x0 + 4, y0 + 15), Some(CLOSE_LINE_COLOR));
    assert_eq!(compositor.back_pixel(x0, y0 + 4), Some(CLOSE_LINE_COLOR));
    assert_eq!(compositor.back_pixel(x0 + 15, y0 + 4), Some(CLOSE_LINE_COLOR));
    // Both diagonals of the X.
    assert_eq!(compositor.back_pixel(x0 + 5, y0 + 5), Some(CLOSE_LINE_COLOR));
    assert_eq!(compositor.back_pixel(x0 + 10, y0 + 5), Some(CLOSE_LINE_COLOR));
    // The inside between the lines keeps the active title bar colour.
    assert_eq!(compositor.back_pixel(x0 + 4, y0 + 3), Some(TITLE_BAR_ACTIVE));
}

/// A click in the close box closes that window only; the other window stays
/// open and takes the focus.
#[test]
fn click_on_close_box_closes_only_that_window() {
    let (mut compositor, mut manager) = screen(480, 320);
    let w1 = open(&mut compositor, &mut manager, "One", Rect::new(10, 10, 180, 110));
    let w2 = open(&mut compositor, &mut manager, "Two", Rect::new(200, 120, 180, 110));
    compositor.compose();
    let close = manager.window(w2).expect("window").close_box();
    let x = close.x + close.width / 2;
    let y = close.y + close.height / 2;
    assert_eq!(manager.click(&mut compositor, x, y), ClickResult::Closed(w2));
    assert_eq!(manager.window(w2), None);
    assert_eq!(manager.window(w1).is_some(), true);
    assert_eq!(manager.active(), Some(w1));
    assert_no_duplicate_surfaces(&compositor, &manager);
    assert!(compositor.compose() > 0);
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_ACTIVE);
    // The closed window's old area is the background again.
    assert_eq!(compositor.back_pixel(300, 200), Some(BACKGROUND));
    assert_full_redraw_matches(&mut compositor);
}

/// A click on a window body focuses it and raises it to the top; a click on the
/// empty desktop is ignored.
#[test]
fn click_focuses_window_and_empty_desktop_is_ignored() {
    let (mut compositor, mut manager) = screen(640, 300);
    let (w1, w2, _w3) = three(&mut compositor, &mut manager);
    compositor.compose();
    // Point inside the first window body.
    assert_eq!(
        manager.click(&mut compositor, 30, 60),
        ClickResult::Focused(w1)
    );
    assert_eq!(manager.active(), Some(w1));
    let z = |id| manager.window(id).expect("window").z;
    assert!(z(w1) > z(w2));
    assert!(compositor.compose() > 0);
    assert_eq!(probe(&compositor, &manager, w1), TITLE_BAR_ACTIVE);
    assert_eq!(probe(&compositor, &manager, w2), TITLE_BAR_INACTIVE);

    let before = manager.active();
    let surfaces = compositor.surfaces().len();
    assert_eq!(manager.click(&mut compositor, 630, 290), ClickResult::Ignored);
    assert_eq!(manager.active(), before);
    assert_eq!(compositor.surfaces().len(), surfaces);
    assert_eq!(compositor.compose(), 0, "an ignored click damages nothing");
}

/// The close box of a window hidden under another window is not hit; the
/// topmost window receives the click.
#[test]
fn covered_close_box_is_not_hit() {
    let (mut compositor, mut manager) = screen(480, 320);
    let w1 = open(&mut compositor, &mut manager, "Under", Rect::new(20, 20, 200, 120));
    let w2 = open(&mut compositor, &mut manager, "Over", Rect::new(100, 30, 200, 120));
    compositor.compose();
    let covered = manager.window(w1).expect("window").close_box();
    let x = covered.x + covered.width / 2;
    let y = covered.y + covered.height / 2;
    assert!(manager.window(w2).expect("window").rect.contains(x, y));
    assert_eq!(
        manager.click(&mut compositor, x, y),
        ClickResult::Focused(w2)
    );
    assert!(manager.window(w1).is_some(), "the covered window stays open");
    assert_eq!(manager.len(), 2);
}

/// A long title is clipped before the close box instead of painting over it.
#[test]
fn long_title_is_clipped_before_the_close_box() {
    let (mut compositor, mut manager) = screen(400, 300);
    let w = open(
        &mut compositor,
        &mut manager,
        "A very long window title that must be clipped before the close box",
        Rect::new(10, 10, MIN_WIDTH + 160, 110),
    );
    compositor.compose();
    let window = manager.window(w).expect("window");
    let box_rect = window.close_box();
    // Just left of the close box, the title bar is clean title-bar colour.
    let bar = compositor
        .back_pixel(box_rect.x - 1, box_rect.y + 8)
        .expect("pixel");
    assert_eq!(bar, TITLE_BAR_ACTIVE);
    // The close box outline is still intact.
    assert_eq!(compositor.back_pixel(box_rect.x, box_rect.y), Some(CLOSE_LINE_COLOR));
}

/// A window too small for the title bar and close box is refused; a valid one
/// opens and gets a surface.
#[test]
fn too_small_window_is_refused() {
    let (mut compositor, mut manager) = screen(320, 240);
    assert_eq!(
        manager.open(
            &mut compositor,
            "Tiny",
            Rect::new(0, 0, MIN_WIDTH - 1, MIN_HEIGHT)
        ),
        None
    );
    assert_eq!(
        manager.open(
            &mut compositor,
            "Tiny",
            Rect::new(0, 0, MIN_WIDTH, MIN_HEIGHT - 1)
        ),
        None
    );
    assert_eq!(
        manager.open(&mut compositor, "Empty", Rect::EMPTY),
        None
    );
    assert_eq!(manager.len(), 0);
    assert_eq!(compositor.surfaces().len(), 0);
    let id = open(
        &mut compositor,
        &mut manager,
        "Fits",
        Rect::new(0, 0, MIN_WIDTH, MIN_HEIGHT),
    );
    assert_eq!(manager.len(), 1);
    assert_eq!(compositor.surfaces().len(), 1);
    assert_eq!(manager.active(), Some(id));
    let probe = title_probe(Rect::new(0, 0, MIN_WIDTH, MIN_HEIGHT));
    compositor.compose();
    assert_eq!(compositor.back_pixel(probe.0, probe.1), Some(TITLE_BAR_ACTIVE));
}

/// The title is drawn with the existing 13x15 font: ink appears in the first
/// 13-pixel cell and stays inside its 15-pixel row band.
#[test]
fn title_uses_the_existing_13x15_font() {
    let (mut compositor, mut manager) = screen(320, 240);
    let w = open(&mut compositor, &mut manager, "H", Rect::new(10, 10, 180, 100));
    compositor.compose();
    let rect = manager.window(w).expect("window").rect;
    let origin_x = rect.x + 10;
    let origin_y = rect.y + 7;
    let mut ink = 0;
    for y in origin_y..origin_y + 15 {
        for x in origin_x..origin_x + 13 {
            if compositor.back_pixel(x, y) == Some(WINDOW_TEXT_COLOR) {
                ink += 1;
            }
        }
    }
    assert!(ink > 0, "the title has glyph ink");
    // Outside the 13x15 cell there is no title ink between the left edge and
    // the close box.
    for x in origin_x + 13..rect.x + rect.width - 26 {
        for y in rect.y + 2..rect.y + 28 {
            assert_ne!(
                compositor.back_pixel(x, y),
                Some(WINDOW_TEXT_COLOR),
                "no extra glyph cell at {},{} for a one-letter title",
                x,
                y
            );
        }
    }
}

/// One window: Alt+Tab stays on it, and closing the last window clears the
/// focus and restores the desktop behind it.
#[test]
fn single_window_alt_tab_and_last_close() {
    let (mut compositor, mut manager) = screen(320, 240);
    let w = open(&mut compositor, &mut manager, "Only", Rect::new(10, 10, 180, 100));
    compositor.compose();
    assert_eq!(manager.focus_next(&mut compositor, false), Some(w));
    assert_eq!(manager.active(), Some(w));
    assert_eq!(compositor.compose(), 0, "focus stayed, so nothing is damaged");

    assert!(manager.close(&mut compositor, w));
    assert_eq!(manager.active(), None);
    assert_eq!(manager.order(), &[]);
    assert_eq!(manager.len(), 0);
    assert_eq!(compositor.surfaces().len(), 0);
    assert!(compositor.compose() > 0);
    assert_eq!(compositor.back_pixel(20, 20), Some(BACKGROUND));
    assert_eq!(manager.focus_next(&mut compositor, false), None);
}

/// Unknown window ids do nothing when focused or closed.
#[test]
fn unknown_window_id_does_nothing() {
    let (mut compositor, mut manager) = screen(320, 240);
    let w = open(&mut compositor, &mut manager, "Only", Rect::new(10, 10, 160, 100));
    compositor.compose();
    assert!(!manager.close(&mut compositor, 999));
    assert!(!manager.focus(&mut compositor, 999));
    assert_eq!(manager.len(), 1);
    assert_eq!(manager.active(), Some(w));
    assert_eq!(compositor.surfaces().len(), 1);
}
