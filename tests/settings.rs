#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/gfx/mod.rs"] mod gfx;
use gfx::settings::{Action, Panel, Values};
use gfx::{Compositor, Rect};

#[test]
fn preview_apply_and_cancel_keep_the_last_committed_values() {
    let original = Values::default();
    assert_eq!(original.alpha(), 224);
    assert!(original.valid());
    let mut panel = Panel::new(original);
    assert_eq!(panel.key(b'-'), Action::Changed);
    assert_eq!(panel.preview().opacity_pct, 87);
    assert_eq!(panel.committed(), original);
    assert_eq!(panel.key(0x1b), Action::Cancelled);
    assert_eq!(panel.preview(), original);
    assert_eq!(panel.key(b'+'), Action::Changed);
    assert_eq!(panel.key(b'\n'), Action::Applied);
    assert_eq!(panel.committed().opacity_pct, 89);
    panel.key(b'-');
    assert_eq!(panel.rollback(), panel.committed());
    assert_eq!(panel.committed().opacity_pct, 89);
}

#[test]
fn pointer_preview_respects_ranges_and_gap_steps() {
    let mut panel = Panel::new(Values::default());
    let rect = Rect::new(400, 216, 480, 400);
    assert_eq!(panel.click(rect, 800, 216 + 76 + 44 * 3), Action::Changed);
    assert_eq!(panel.preview().inner_gap_px, 2);
    assert_eq!(panel.committed().inner_gap_px, 0);
    for _ in 0..20 { panel.click(rect, 800, 216 + 76 + 44 * 3); }
    assert_eq!(panel.preview().inner_gap_px, 16);
    assert!(panel.preview().valid());
    assert_eq!(panel.click(rect, 800, rect.bottom() - 24), Action::Cancelled);
    assert_eq!(panel.preview().inner_gap_px, 0);
}

#[test]
fn panel_pixels_are_grayscale_and_confined_to_its_surface() {
    let mut compositor = Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let id = compositor.add_surface(480, 400).unwrap();
    let surface = compositor.surface_mut(id).unwrap();
    Panel::new(Values::default()).paint(surface);
    for pixel in &surface.pixels {
        assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
        assert_eq!((pixel >> 8) & 255, pixel & 255);
    }
    assert_eq!(surface.pixel(200, 320), gfx::tokens::GLASS_TINT);
}
