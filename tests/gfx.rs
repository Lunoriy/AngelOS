//! Host tests for the compositor core in `kernel/src/gfx.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the same compositor source into a host binary:
//!
//!   rustc --edition 2021 --test tests/gfx.rs -o build/gfx_test
//!   ./build/gfx_test
//!
//! It needs no crate, no target and no display. It covers the parts that do not
//! touch the framebuffer: blending, damage union and merge, clipping against the
//! surface bounds, z-order sorting, rounded-corner coverage and the cursor
//! damage counter.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

use gfx::{
    blend, blend_opacity, blend_over, blend_with, decode_pixel, div255, encode_pixel, mul255,
    Compositor, Damage, Rect, MAX_DAMAGE, MAX_SURFACES,
};

const BACKGROUND: u32 = 0xFF10_1418;
const PANEL: u32 = 0x803A_6EA5;

/// The shift form of `x / 255` must agree with the long division everywhere it
/// can be used, otherwise every blended pixel is off by one.
#[test]
fn div255_is_exact_for_every_channel_product() {
    for value in 0..=65_025u32 {
        assert_eq!(div255(value), (value + 127) / 255, "value {}", value);
    }
}

/// A half-transparent white pixel over black is mid grey, not light grey and not
/// black: this pins the rounding of the whole blend.
#[test]
fn half_transparent_white_over_black_is_mid_grey() {
    assert_eq!(blend(0xFF00_0000, 0x80FF_FFFF), 0xFF80_8080);
    assert_eq!(blend(0xFF00_0000, 0x40FF_FFFF), 0xFF40_4040);
}

/// Half-transparent red over mid grey. The red channel moves halfway to 255, the
/// other two channels move halfway to zero.
#[test]
fn half_transparent_red_over_grey_blends_each_channel() {
    assert_eq!(blend(0xFF80_8080, 0x80FF_0000), 0xFFC0_4040);
}

/// The documented fast paths: an opaque source is a copy, a transparent source
/// changes nothing, and a zero opacity leaves the destination alone.
#[test]
fn opaque_pixels_are_copied_and_transparent_pixels_are_skipped() {
    let destination = 0xFF12_3456;
    let source = 0xFFAB_CDEF;
    assert_eq!(blend(destination, source), source);
    assert_eq!(blend(destination, 0x00AB_CDEF), destination);
    assert_eq!(blend_with(destination, source, 255), source);
    assert_eq!(blend_with(destination, source, 0), destination);
    assert_eq!(blend_opacity(destination, source, 0), destination);
}

/// Opacity multiplies into the pixel alpha before the blend.
#[test]
fn surface_opacity_scales_the_pixel_alpha() {
    assert_eq!(blend_opacity(0xFF00_0000, 0xFFFF_FFFF, 128), 0xFF80_8080);
    assert_eq!(blend_opacity(0xFF00_0000, 0xFFFF_FFFF, 64), 0xFF40_4040);
    assert_eq!(mul255(255, 128), 128);
    assert_eq!(mul255(128, 128), 64);
    assert_eq!(mul255(255, 255), 255);
}

/// Painting a surface keeps its transparency, and over an opaque destination the
/// straight-alpha operator must equal the frame-path blend.
#[test]
fn painting_a_surface_keeps_its_alpha() {
    assert_eq!(blend_over(0, PANEL), PANEL);
    assert_eq!(blend_over(0xFF10_1418, PANEL), blend(0xFF10_1418, PANEL));
    // An opaque source replaces whatever was there.
    assert_eq!(blend_over(PANEL, 0xFFFF_FFFF), 0xFFFF_FFFF);
    // Nothing in front of it: nothing changes.
    assert_eq!(blend_over(PANEL, 0x00FF_FFFF), PANEL);
}

// ---------------------------------------------------------------------------
// Rectangles, damage and clipping
// ---------------------------------------------------------------------------

#[test]
fn rectangle_union_and_intersection() {
    let a = Rect::new(0, 0, 10, 10);
    let b = Rect::new(20, 5, 10, 10);
    assert_eq!(a.union(&b), Rect::new(0, 0, 30, 15));
    assert_eq!(a.intersect(&b), Rect::EMPTY);
    assert_eq!(a.intersect(&Rect::new(5, 5, 20, 20)), Rect::new(5, 5, 5, 5));
    // An empty operand never grows a union.
    assert_eq!(a.union(&Rect::EMPTY), a);
    assert_eq!(Rect::EMPTY.union(&a), a);
    assert_eq!(a.area(), 100);
    assert_eq!(Rect::EMPTY.area(), 0);
}

#[test]
fn rectangle_containment_and_negative_coordinates() {
    let outer = Rect::new(-10, -10, 40, 40);
    assert!(outer.contains_rect(&Rect::new(0, 0, 10, 10)));
    assert!(!outer.contains_rect(&Rect::new(20, 20, 20, 20)));
    assert!(outer.contains(0, 0));
    assert!(!outer.contains(40, 40));
    let off = Rect::new(-5, -5, 10, 10);
    assert_eq!(off.intersect(&Rect::new(0, 0, 10, 10)), Rect::new(0, 0, 5, 5));
}

/// Damage keeps two distant rectangles apart and merges two that touch, so a
/// cursor move costs one small rectangle and a full repaint costs one large one.
#[test]
fn damage_keeps_distant_rectangles_and_merges_touching_ones() {
    let mut damage = Damage::new();
    damage.add(Rect::new(0, 0, 10, 10));
    damage.add(Rect::new(500, 500, 10, 10));
    assert_eq!(damage.len(), 2);
    assert_eq!(damage.bounds(), Rect::new(0, 0, 510, 510));
    assert_eq!(damage.area(), 200);

    let mut touching = Damage::new();
    touching.add(Rect::new(0, 0, 10, 10));
    touching.add(Rect::new(9, 0, 10, 10));
    assert_eq!(touching.len(), 1);
    assert_eq!(touching.rects()[0], Rect::new(0, 0, 19, 10));
    assert_eq!(touching.merges(), 1);
}

/// A rectangle that is already covered must not be added twice.
#[test]
fn damage_drops_a_covered_rectangle() {
    let mut damage = Damage::new();
    damage.add(Rect::new(0, 0, 100, 100));
    damage.add(Rect::new(10, 10, 20, 20));
    assert_eq!(damage.len(), 1);
    assert_eq!(damage.area(), 10_000);
    // A larger rectangle replaces the smaller one.
    damage.add(Rect::new(0, 0, 200, 50));
    assert_eq!(damage.len(), 1);
    assert_eq!(damage.rects()[0], Rect::new(0, 0, 200, 100));
}

/// More damage than the list holds must widen the list, never lose a pixel.
#[test]
fn damage_never_loses_a_rectangle_when_the_list_is_full() {
    let mut damage = Damage::new();
    let mut added = [Rect::EMPTY; 20];
    for index in 0..added.len() {
        let rect = Rect::new(index as i32 * 300, 0, 10, 10);
        added[index] = rect;
        damage.add(rect);
    }
    assert_eq!(damage.len(), MAX_DAMAGE);
    for rect in added.iter() {
        let covered = damage
            .rects()
            .iter()
            .any(|kept| kept.contains_rect(rect));
        assert!(covered, "damage {:?} must stay covered", rect);
    }
}

/// A surface never draws outside its clip, even when its pixel buffer is full.
#[test]
fn a_surface_draws_only_inside_its_clip() {
    let mut compositor = Compositor::new(32, 32, BACKGROUND).expect("back buffer");
    let id = compositor.add_surface(16, 16).expect("surface");
    let red = 0xFFFF_0000;
    {
        let surface = compositor.surface_mut(id).expect("surface");
        surface.x = 8;
        surface.y = 8;
        surface.clip = Rect::new(0, 0, 16, 16);
        surface.fill_rect(Rect::new(0, 0, 16, 16), red);
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(12, 12), Some(red), "inside the clip");
    assert_eq!(compositor.back_pixel(7, 7), Some(BACKGROUND), "left of the clip");
    assert_eq!(compositor.back_pixel(16, 12), Some(BACKGROUND), "right of the clip");
    assert_eq!(compositor.back_pixel(12, 16), Some(BACKGROUND), "below the clip");
}

/// A moved surface repaints what it left behind.
#[test]
fn moving_a_surface_restores_the_background_it_left() {
    let mut compositor = Compositor::new(64, 64, BACKGROUND).expect("back buffer");
    let id = compositor.add_surface(16, 16).expect("surface");
    {
        let surface = compositor.surface_mut(id).expect("surface");
        surface.fill_rect(Rect::new(0, 0, 16, 16), 0xFF00_FF00);
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(2, 2), Some(0xFF00_FF00));
    if let Some(surface) = compositor.surface_mut(id) {
        surface.move_to(20, 20);
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(2, 2), Some(BACKGROUND), "vacated area");
    assert_eq!(compositor.back_pixel(22, 22), Some(0xFF00_FF00), "new position");
}

/// Back to front: the higher z-order wins no matter in which order the surfaces
/// were added.
#[test]
fn z_order_decides_which_surface_is_on_top() {
    let mut compositor = Compositor::new(16, 16, BACKGROUND).expect("back buffer");
    let blue = compositor.add_surface(16, 16).expect("surface");
    let red = compositor.add_surface(16, 16).expect("surface");
    {
        let surface = compositor.surface_mut(blue).expect("surface");
        surface.z = 5;
        surface.fill_rect(Rect::new(0, 0, 16, 16), 0xFF00_00FF);
    }
    {
        let surface = compositor.surface_mut(red).expect("surface");
        surface.z = 1;
        surface.fill_rect(Rect::new(0, 0, 16, 16), 0xFFFF_0000);
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(0, 0), Some(0xFF00_00FF));

    // Swap the order: the red surface is now in front.
    if let Some(surface) = compositor.surface_mut(blue) {
        surface.z = 1;
        surface.invalidate_all();
    }
    if let Some(surface) = compositor.surface_mut(red) {
        surface.z = 5;
        surface.invalidate_all();
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(0, 0), Some(0xFFFF_0000));

    // The list itself is sorted by z-order, back to front, and stable.
    let order: Vec<i32> = compositor.surfaces().iter().map(|surface| surface.z).collect();
    assert_eq!(&order[..], &[1, 5]);
}

/// A half-transparent rounded panel over a solid background: the exact pixel the
/// QEMU check in `scripts/test.sh` looks for, computed here on the host.
#[test]
fn rounded_half_transparent_panel_blends_its_edges_and_its_middle() {
    let mut compositor = Compositor::new(400, 300, BACKGROUND).expect("back buffer");
    let id = compositor.add_surface(320, 200).expect("panel");
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = 32;
        surface.y = 32;
        surface.z = 10;
        surface.fill_round_rect(Rect::new(0, 0, 320, 200), 24, PANEL);
    }
    compositor.compose();
    // Inside the panel, away from the corners.
    assert_eq!(compositor.back_pixel(40, 40), Some(0xFF25_415F));
    // The rounded corner leaves the background alone.
    assert_eq!(compositor.back_pixel(32, 32), Some(BACKGROUND));
    // Seven pixels into the corner, past the arc, the shape has started.
    assert_ne!(compositor.back_pixel(39, 39), Some(BACKGROUND));
    // Outside the panel.
    assert_eq!(compositor.back_pixel(0, 0), Some(BACKGROUND));
}

/// A zero radius is a plain rectangle, so the two paths agree.
#[test]
fn rounded_rectangle_with_zero_radius_is_a_rectangle() {
    let mut compositor = Compositor::new(32, 32, BACKGROUND).expect("back buffer");
    let id = compositor.add_surface(16, 16).expect("surface");
    if let Some(surface) = compositor.surface_mut(id) {
        surface.fill_round_rect(Rect::new(0, 0, 16, 16), 0, 0xFFFF_FFFF);
    }
    compositor.compose();
    assert_eq!(compositor.back_pixel(0, 0), Some(0xFFFF_FFFF));
    assert_eq!(compositor.back_pixel(15, 15), Some(0xFFFF_FFFF));
}

/// The padlock on the frame budget: a cursor move must present a small
/// rectangle, not the screen.
#[test]
fn a_cursor_move_damages_a_small_rectangle_only() {
    let mut compositor = Compositor::new(1280, 800, BACKGROUND).expect("back buffer");
    let cursor = compositor.add_cursor(100, 100).expect("cursor");
    let screen_area = 1280 * 800;
    assert!(compositor.compose() > 0);
    let first_frame = compositor.stats().composed_pixels;
    assert_eq!(first_frame, screen_area as u64, "the first frame is complete");
    assert_eq!(compositor.compose(), 0, "an unchanged frame composes nothing");

    assert!(compositor.move_cursor(4, 4));
    let damage = compositor.cursor_damage();
    assert_eq!(damage, Rect::new(100, 100, 16, 23));
    assert_eq!(damage.area(), 368);
    let composed = compositor.compose();
    assert_eq!(composed, damage.area(), "only the damaged rectangle is composed");
    assert!(
        composed < screen_area as i64 / 100,
        "a cursor move must stay far below one percent of the frame"
    );
    // The cursor is on top of everything and drawn opaque.
    assert_eq!(compositor.back_pixel(104, 104), Some(0xFFFF_FFFF));
    assert_eq!(compositor.surface(cursor).map(|s| s.z), Some(i32::MAX));
}

/// The surface limit is a real limit, not a silent drop.
#[test]
fn surface_count_is_limited() {
    let mut compositor = Compositor::new(16, 16, BACKGROUND).expect("back buffer");
    for _ in 0..MAX_SURFACES {
        assert!(compositor.add_surface(4, 4).is_some());
    }
    assert!(compositor.add_surface(4, 4).is_none());
}

// ---------------------------------------------------------------------------
// GOP pixel layouts
// ---------------------------------------------------------------------------

#[test]
fn gop_pixel_layouts_round_trip() {
    let red = 0x00FF_0000;
    // Format 1 stores B, G, R in memory and needs no swap.
    assert_eq!(encode_pixel(1, red), red);
    assert_eq!(decode_pixel(1, red), red);
    // Format 0 stores R, G, B, so the word is byte swapped.
    let encoded = encode_pixel(0, red);
    assert_eq!(encoded, 0x0000_00FF);
    assert_eq!(decode_pixel(0, encoded), red);
}

/// The self-test the kernel runs (`gfx selftest`) must pass here first. Both
/// are the same function, so a failure in QEMU is a real compositor fault and
/// not a check that could never succeed.
#[test]
fn the_kernel_self_test_passes() {
    let (checks, failures) = gfx::self_test();
    assert_eq!(failures, 0, "{} checks, {} failures", checks, failures);
    assert_eq!(checks, 9);
}

/// An oversized back buffer is refused instead of exhausting the heap.
#[test]
fn oversized_back_buffer_is_refused() {
    assert!(Compositor::new(0, 100, BACKGROUND).is_none());
    assert!(Compositor::new(9000, 9000, BACKGROUND).is_none());
    assert!(Compositor::new(64, 64, BACKGROUND).is_some());
}
