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
//! surface bounds, z-order sorting, rounded-corner coverage, the cursor damage
//! counter, the desktop image and the BMP reader that fills it.

#![allow(dead_code)]

extern crate alloc;

use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

#[path = "../kernel/src/wallpaper/mod.rs"]
mod wallpaper;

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
    assert!(composed > 0 && composed <= damage.area(), "only changed pixels are repainted");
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

#[test]
fn bitmask_backend_validates_and_scales_channels() {
    let rgb565 = gfx::Framebuffer { base: 0, stride: 1, format: 2,
        mask: [0xF800, 0x07E0, 0x001F] };
    assert!(gfx::valid_pixel_mask(rgb565.mask));
    assert!(!gfx::valid_pixel_mask([0xF000, 0x0F00, 0x0F00]));
    assert!(!gfx::valid_pixel_mask([0xF500, 0x00F0, 0x000F]));
    assert_eq!(gfx::encode_scanout(rgb565, 0x00FF_0000), 0xF800);
    assert_eq!(gfx::decode_scanout(rgb565, 0xF800), 0x00FF_0000);
    let encoded = gfx::encode_scanout(rgb565, 0x0080_8080);
    let decoded = gfx::decode_scanout(rgb565, encoded);
    for shift in [0, 8, 16] {
        let channel = (decoded >> shift) & 255;
        assert!((channel as i32 - 128).abs() <= 4);
    }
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

// ---------------------------------------------------------------------------
// Wallpaper: the BMP reader, the scaler and the desktop surface
// ---------------------------------------------------------------------------

use wallpaper::{decode_bmp, fit_to_screen, fitted_size, BmpError, WALLPAPER_FILE};

/// Z-order of the desktop layer, the same value the boot path installs.
const DESKTOP_Z: i32 = i32::MIN;

/// Fill one opaque full-screen surface with an image, the way the boot path
/// does it: the pixels go straight in, then the whole surface is damaged once.
fn install_desktop(compositor: &mut Compositor, image: &[u32]) -> u32 {
    let (width, height) = (compositor.width(), compositor.height());
    let id = compositor.add_surface(width, height).expect("desktop surface");
    let surface = compositor.surface_mut(id).expect("desktop surface");
    assert_eq!(surface.pixels.len(), image.len());
    surface.pixels.copy_from_slice(image);
    surface.z = DESKTOP_Z;
    surface.opacity = gfx::OPAQUE;
    surface.invalidate_all();
    id
}

/// Build a 24-bit uncompressed BMP in memory, the way a writer app does: rows
/// bottom-up unless `top_down`, padded to four bytes, `depth` as given so a test
/// can hand in a bit depth the reader must refuse.
fn bmp(
    width: i32,
    height: i32,
    depth: u16,
    top_down: bool,
    pixel: impl Fn(i32, i32) -> (u8, u8, u8),
) -> Vec<u8> {
    let stride = (width as usize * 3 + 3) & !3usize;
    let mut bytes = Vec::new();
    bytes.resize(54 + stride * height as usize, 0u8);
    bytes[0] = b'B';
    bytes[1] = b'M';
    let file_size = bytes.len() as u32;
    bytes[2..6].copy_from_slice(&file_size.to_le_bytes());
    bytes[10..14].copy_from_slice(&54u32.to_le_bytes());
    bytes[14..18].copy_from_slice(&40u32.to_le_bytes());
    let stored_height = if top_down { -height } else { height };
    bytes[18..22].copy_from_slice(&width.to_le_bytes());
    bytes[22..26].copy_from_slice(&stored_height.to_le_bytes());
    bytes[26..28].copy_from_slice(&1u16.to_le_bytes());
    bytes[28..30].copy_from_slice(&depth.to_le_bytes());
    for y in 0..height {
        let row = if top_down { y } else { height - 1 - y };
        let base = 54 + row as usize * stride;
        for x in 0..width {
            let (red, green, blue) = pixel(x, y);
            let at = base + x as usize * 3;
            bytes[at] = blue;
            bytes[at + 1] = green;
            bytes[at + 2] = red;
        }
    }
    bytes
}

/// The name in the tree has to be a short FAT name, or the boot-volume reader
/// will never find the file it is looking for.
#[test]
fn the_wallpaper_name_fits_an_eight_dot_three_entry() {
    let (base, extension) = WALLPAPER_FILE.split_once('.').expect("name and extension");
    assert!(!base.is_empty() && base.len() <= 8, "base name {}", base);
    assert_eq!(extension, "BMP");
}

/// A valid 24-bit BMP, bottom-up as the format usually is: top-left is red and
/// bottom-right is blue in the decoded image, not in the file.
#[test]
fn bmp_reader_decodes_a_24_bit_image() {
    let bytes = bmp(4, 2, 24, false, |x, y| {
        if x == 0 && y == 0 {
            (255, 0, 0)
        } else if x == 3 && y == 1 {
            (0, 0, 255)
        } else {
            (0, 0, 0)
        }
    });
    let bitmap = decode_bmp(&bytes).expect("valid BMP");
    assert_eq!((bitmap.width, bitmap.height), (4, 2));
    assert_eq!(bitmap.pixels.len(), 8);
    assert_eq!(bitmap.pixels[0], 0xFFFF_0000, "top-left pixel");
    assert_eq!(bitmap.pixels[7], 0xFF00_00FF, "bottom-right pixel");
}

/// A negative height stores the top row first; the reader must not flip twice.
#[test]
fn bmp_reader_decodes_a_top_down_image() {
    let bytes = bmp(2, 2, 24, true, |x, y| {
        if x == 0 && y == 0 {
            (255, 0, 0)
        } else {
            (0, 0, 0)
        }
    });
    let bitmap = decode_bmp(&bytes).expect("valid top-down BMP");
    assert_eq!(bitmap.pixels[0], 0xFFFF_0000);
    assert_eq!(bitmap.pixels[1], 0xFF00_0000);
}

/// An odd width pads every row to four bytes. Reading the padding as a pixel
/// shifts the whole picture, so every pixel of both rows is checked.
#[test]
fn bmp_reader_handles_an_odd_width_row_padding() {
    let bytes = bmp(3, 2, 24, false, |x, y| {
        (0, (x * 10 + 1) as u8, (y * 20 + 2) as u8)
    });
    // 3 pixels are 9 bytes, so the stride is 12 and 3 bytes per row are padding.
    assert_eq!(bytes.len(), 54 + 24);
    let bitmap = decode_bmp(&bytes).expect("valid BMP with an odd width");
    assert_eq!((bitmap.width, bitmap.height), (3, 2));
    for (index, pixel) in bitmap.pixels.iter().enumerate() {
        let x = index as i32 % 3;
        let y = index as i32 / 3;
        let expected = 0xFF00_0000 | ((x * 10 + 1) as u32) << 8 | (y * 20 + 2) as u32;
        assert_eq!(*pixel, expected, "pixel {}, row {}", x, y);
    }
}

/// A file that ends inside its pixel rows is refused, not half decoded.
#[test]
fn bmp_reader_refuses_a_truncated_file() {
    let bytes = bmp(4, 4, 24, false, |_, _| (1, 2, 3));
    let truncated = &bytes[..bytes.len() - 8];
    assert_eq!(decode_bmp(truncated).err(), Some(BmpError::Truncated));
    // Short of even the two headers is a different, earlier refusal.
    assert_eq!(decode_bmp(&bytes[..40]).err(), Some(BmpError::TooShort));
}

/// Anything that is not 24 bits per pixel is refused before the pixel loop runs.
#[test]
fn bmp_reader_refuses_a_wrong_bit_depth() {
    for depth in [1u16, 8, 16, 32] {
        let bytes = bmp(2, 2, depth, false, |_, _| (1, 2, 3));
        assert_eq!(
            decode_bmp(&bytes).err(),
            Some(BmpError::WrongBitDepth),
            "{} bits per pixel must be refused",
            depth
        );
    }
}

/// A file with no `BM` signature is not a bitmap at all.
#[test]
fn bmp_reader_refuses_a_foreign_file() {
    let mut bytes = bmp(2, 2, 24, false, |_, _| (0, 0, 0));
    bytes[0] = b'X';
    assert_eq!(decode_bmp(&bytes).err(), Some(BmpError::NotBmp));
    // A compressed header is refused as well rather than read as plain rows.
    let mut compressed = bmp(2, 2, 24, false, |_, _| (0, 0, 0));
    compressed[30] = 1;
    assert_eq!(
        decode_bmp(&compressed).err(),
        Some(BmpError::UnsupportedCompression)
    );
}

/// The scaler fits the screen and keeps the aspect ratio: a 4x2 image on a
/// 10x10 screen is 10x5 with the flat colour above and below it.
#[test]
fn fit_keeps_the_aspect_ratio_and_centres_the_image() {
    assert_eq!(fitted_size(4, 2, 10, 10), Some((10, 5)));
    assert_eq!(fitted_size(2, 4, 10, 10), Some((5, 10)));
    assert_eq!(fitted_size(4, 2, 8, 8), Some((8, 4)));
    assert_eq!(fitted_size(0, 2, 8, 8), None);

    let bytes = bmp(4, 2, 24, false, |_, _| (0x20, 0x40, 0x60));
    let bitmap = decode_bmp(&bytes).expect("valid BMP");
    let screen = fit_to_screen(&bitmap, 10, 10, BACKGROUND).expect("fitted layer");
    assert_eq!(screen.len(), 100);
    assert_eq!(screen[0], BACKGROUND, "letterbox above the image");
    assert_eq!(screen[5 * 10 + 5], 0xFF20_4060, "the image, scaled up");
    assert_eq!(screen[9 * 10 + 9], BACKGROUND, "letterbox below the image");
}

#[test]
fn boot_wallpaper_frame_is_grayscale() {
    assert!(include_str!("../kernel/src/wallpaper/boot.rs").contains("super::grayscale(*source)"));
    let mut compositor = Compositor::new(4, 4, 0xFF08_0808).expect("back buffer");
    let mut image = Vec::new();
    for n in 0..16 {
        image.push(wallpaper::grayscale(0xFF12_80D0 + n));
    }
    install_desktop(&mut compositor, &image);
    compositor.compose();
    for y in 0..4 {
        for x in 0..4 {
            let pixel = compositor.back_pixel(x, y).unwrap();
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
            assert_eq!((pixel >> 8) & 255, pixel & 255);
        }
    }
}

/// The desktop layer is one opaque full-screen surface below every window: it
/// is painted once, an unchanged frame paints nothing, and a window over it is
/// what the user sees.
#[test]
fn the_desktop_surface_is_painted_once_and_sits_behind_every_window() {
    let mut compositor = Compositor::new(16, 16, BACKGROUND).expect("back buffer");
    let mut image = Vec::new();
    image.resize(16 * 16, 0xFF20_4060);
    install_desktop(&mut compositor, &image);
    assert_eq!(compositor.compose(), 16 * 16, "the layer is painted once");
    assert_eq!(compositor.back_pixel(0, 0), Some(0xFF20_4060));
    assert_eq!(compositor.back_pixel(15, 15), Some(0xFF20_4060));
    assert_eq!(compositor.compose(), 0, "an unchanged frame paints nothing");

    let window = compositor.add_surface(8, 8).expect("window");
    if let Some(surface) = compositor.surface_mut(window) {
        surface.x = 4;
        surface.y = 4;
        surface.z = 20;
        surface.fill_rect(Rect::new(0, 0, 8, 8), 0xFF00_00FF);
    }
    assert!(compositor.compose() > 0);
    assert_eq!(compositor.back_pixel(4, 4), Some(0xFF00_00FF), "the window");
    assert_eq!(compositor.back_pixel(0, 0), Some(0xFF20_4060), "the desktop");
}

/// The point of the wallpaper: the blurred rectangle behind a window shows the
/// image, not the flat colour the desktop had before.
#[test]
fn a_blur_behind_a_window_shows_the_wallpaper() {
    // A one-colour image: a blurred backdrop of it is that colour exactly, and
    // it is not the flat background the compositor would otherwise paint.
    let mut compositor = Compositor::new(32, 32, BACKGROUND).expect("back buffer");
    let mut image = Vec::new();
    image.resize(32 * 32, 0xFF20_4060);
    install_desktop(&mut compositor, &image);
    let window = compositor.add_surface(32, 32).expect("window");
    if let Some(surface) = compositor.surface_mut(window) {
        // The window stays fully transparent, so the frame keeps the backdrop
        // and any other value would be the compositor blending something.
        surface.set_blur_radius(4);
    }
    assert!(compositor.compose() > 0);
    assert!(compositor.stats().blur_pixels > 0, "the blur ran");
    assert_ne!(compositor.back_pixel(16, 16), Some(BACKGROUND));
    assert_eq!(compositor.back_pixel(16, 16), Some(0xFF20_4060));

    // Two colours with a seam: a blur that reads the image mixes them, so the
    // pixel on the seam is neither side and the sides away from it are kept.
    let mut split = Compositor::new(32, 32, BACKGROUND).expect("back buffer");
    let mut image = Vec::new();
    for _row in 0..32 {
        for x in 0..32 {
            image.push(if x < 16 { 0xFF00_0000 } else { 0xFFF0_F0F0 });
        }
    }
    install_desktop(&mut split, &image);
    let window = split.add_surface(32, 32).expect("window");
    if let Some(surface) = split.surface_mut(window) {
        surface.set_blur_radius(4);
    }
    assert!(split.compose() > 0);
    let seam = split.back_pixel(15, 16).expect("inside the screen");
    assert_ne!(seam, 0xFF00_0000, "the seam is not the dark side");
    assert_ne!(seam, 0xFFF0_F0F0, "the seam is not the light side");
    assert_eq!(split.back_pixel(1, 16), Some(0xFF00_0000));
    assert_eq!(split.back_pixel(30, 16), Some(0xFFF0_F0F0));
}

fn frame_pixels(compositor: &Compositor) -> Vec<u32> {
    let mut pixels = Vec::new();
    for y in 0..compositor.height() {
        for x in 0..compositor.width() {
            pixels.push(compositor.back_pixel(x, y).unwrap());
        }
    }
    pixels
}

fn assert_frame_oracles(compositor: &mut Compositor, before: &[u32]) {
    let changed = compositor.compose();
    let after = frame_pixels(compositor);
    let mut count = 0;
    for y in 0..compositor.height() {
        for x in 0..compositor.width() {
            let index = (y * compositor.width() + x) as usize;
            let written = compositor.repaint_rects().iter().any(|rect| rect.contains(x, y));
            assert_eq!(written, before[index] != after[index], "repaint at ({x},{y})");
            let pixel = after[index];
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255, "red/green at ({x},{y})");
            assert_eq!((pixel >> 8) & 255, pixel & 255, "green/blue at ({x},{y})");
            count += u32::from(written);
        }
    }
    assert_eq!(changed, count as i64);
    compositor.invalidate_all();
    assert_eq!(compositor.compose(), 0, "full recomposition must match the partial frame");
    assert_eq!(frame_pixels(compositor), after);
}

#[test]
fn damage_and_grayscale_oracles_cover_overlapping_glass() {
    let mut compositor = Compositor::new(96, 72, gfx::BACKGROUND).unwrap();
    let wallpaper = compositor.add_surface(96, 72).unwrap();
    {
        let surface = compositor.surface_mut(wallpaper).unwrap();
        for y in 0..72 {
            for x in 0..96 {
                surface.pixels[(y * 96 + x) as usize] = wallpaper::static_pixel(x, y, 96, 72);
            }
        }
        surface.invalidate_all();
    }
    let lower = compositor.add_surface(48, 40).unwrap();
    {
        let surface = compositor.surface_mut(lower).unwrap();
        surface.move_to(10, 10);
        surface.set_glass_material();
        surface.fill_round_rect(Rect::new(0, 0, 48, 40), gfx::tokens::FLOAT_RADIUS,
            gfx::tokens::GLASS_TINT);
        surface.put(15, 15, gfx::tokens::PRIMARY);
    }
    let upper = compositor.add_surface(36, 32).unwrap();
    {
        let surface = compositor.surface_mut(upper).unwrap();
        surface.move_to(32, 24);
        surface.set_glass_material();
        surface.fill_round_rect(Rect::new(0, 0, 36, 32), gfx::tokens::FLOAT_RADIUS,
            gfx::tokens::GLASS_TINT);
    }
    compositor.compose();
    let mut before = frame_pixels(&compositor);
    compositor.surface_mut(wallpaper).unwrap().put(28, 26, 0xFF80_8080);
    assert_frame_oracles(&mut compositor, &before);
    before = frame_pixels(&compositor);
    compositor.surface_mut(upper).unwrap().move_to(44, 30);
    assert_frame_oracles(&mut compositor, &before);
    before = frame_pixels(&compositor);
    compositor.surface_mut(upper).unwrap().move_to(80, 60);
    assert_frame_oracles(&mut compositor, &before);
    compositor.add_cursor(90, 64).unwrap();
    compositor.compose();
    before = frame_pixels(&compositor);
    compositor.move_cursor(3, 2);
    assert_frame_oracles(&mut compositor, &before);
    before = frame_pixels(&compositor);
    compositor.surface_mut(lower).unwrap().put(15, 15, gfx::tokens::PRIMARY);
    assert_frame_oracles(&mut compositor, &before);
}

#[test]
fn two_independent_outputs_receive_only_their_own_region() {
    let mut compositor = Compositor::new(2304, 800, BACKGROUND).unwrap();
    let mut left = vec![0xDEAD_BEEFu32; 1280 * 800];
    let mut right = vec![0xBEEF_CAFEu32; 1032 * 768]; // padded stride, format 0
    let left_target = gfx::Framebuffer {
        base: left.as_mut_ptr() as u64,
        stride: 1280,
        format: 1,
        mask: [0; 3],
    };
    let right_target = gfx::Framebuffer {
        base: right.as_mut_ptr() as u64,
        stride: 1032,
        format: 0,
        mask: [0; 3],
    };
    let outputs = [
        gfx::Scanout { rect: Rect::new(0, 0, 1280, 800), target: left_target },
        gfx::Scanout { rect: Rect::new(1280, 0, 1024, 768), target: right_target },
    ];
    assert!(compositor.configure_outputs(&outputs));
    assert_eq!(compositor.outputs().len(), 2);
    assert_eq!(compositor.width(), 2304);
    assert_eq!(compositor.height(), 800);

    let a = compositor.add_surface(1280, 800).unwrap();
    let b = compositor.add_surface(1024, 768).unwrap();
    {
        let sa = compositor.surface_mut(a).unwrap();
        sa.x = 0;
        sa.y = 0;
        sa.fill_rect(Rect::new(0, 0, 1280, 800), 0xFF11_2233);
    }
    {
        let sb = compositor.surface_mut(b).unwrap();
        sb.x = 1280;
        sb.y = 0;
        sb.fill_rect(Rect::new(0, 0, 1024, 768), 0xFF44_5566);
    }
    assert!(compositor.compose() > 0);
    let presented = compositor.present();
    assert_eq!(presented, 1280 * 800 + 1024 * 768);
    // Left output: every pixel, no padding in its stride.
    assert_eq!(left[0], 0xFF11_2233);
    assert_eq!(left[1280 * 799 + 1279], 0xFF11_2233);
    assert!(left.iter().all(|pixel| *pixel == 0xFF11_2233));
    // Right output: BGR memory layout (format 0), padded columns untouched.
    assert_eq!(right[0], gfx::encode_pixel(0, 0xFF44_5566));
    assert_eq!(right[767 * 1032 + 1023], gfx::encode_pixel(0, 0xFF44_5566));
    for y in 0..768 {
        for x in 1024..1032 {
            assert_eq!(right[y * 1032 + x], 0xBEEF_CAFE, "padding at {},{}", x, y);
        }
    }

    // A change confined to the right output leaves the left buffer alone.
    {
        let sb = compositor.surface_mut(b).unwrap();
        sb.fill_rect(Rect::new(10, 10, 20, 20), 0xFFFF_FFFF);
    }
    assert!(compositor.compose() > 0);
    assert_eq!(compositor.present(), 20 * 20);
    assert_eq!(right[10 * 1032 + 10], gfx::encode_pixel(0, 0xFFFF_FFFF));
    assert!(left.iter().all(|pixel| *pixel == 0xFF11_2233));

    // Removing the second output shrinks the canvas and rejects an empty set.
    assert!(compositor.configure_outputs(&outputs[..1]));
    assert_eq!(compositor.width(), 1280);
    assert_eq!(compositor.outputs().len(), 1);
    assert!(!compositor.configure_outputs(&[]));
    assert!(!compositor.configure_outputs(&outputs[..1].iter().copied().map(|o| gfx::Scanout {
        rect: Rect::new(-1, 0, o.rect.width, o.rect.height),
        target: o.target,
    }).collect::<Vec<_>>()));
}

#[test]
fn flushes_only_the_damaged_region_in_output_coordinates() {
    use std::sync::Mutex;
    static FLUSHED: Mutex<Vec<Rect>> = Mutex::new(Vec::new());
    fn record(rect: Rect, _: Option<gfx::OpaqueRegion<'_>>) {
        FLUSHED.lock().unwrap().push(rect);
    }

    let mut left = [0u32; 16 * 16];
    let mut right = [0u32; 16 * 16];
    let target = |pixels: &mut [u32]| gfx::Framebuffer {
        base: pixels.as_mut_ptr() as u64,
        stride: 16,
        format: 1,
        mask: [0; 3],
    };
    let left_target = target(&mut left);
    let right_target = target(&mut right);
    let mut compositor = gfx::Compositor::new(32, 16, 0xff01_0101).unwrap();
    assert!(compositor.configure_outputs(&[
        gfx::Scanout { rect: Rect::new(0, 0, 16, 16), target: left_target },
        gfx::Scanout { rect: Rect::new(16, 0, 16, 16), target: right_target },
    ]));
    compositor.set_scanout_flush(right_target, record, false);
    compositor.frame();
    compositor.frame();
    assert_eq!(*FLUSHED.lock().unwrap(), [Rect::new(0, 0, 16, 16)]);

    let id = compositor.add_surface(5, 3).unwrap();
    let surface = compositor.surface_mut(id).unwrap();
    surface.x = 14;
    surface.y = 5;
    surface.fill_rect(Rect::new(0, 0, 5, 3), 0xffab_cdef);
    compositor.frame();
    assert_eq!(*FLUSHED.lock().unwrap(), [Rect::new(0, 0, 16, 16), Rect::new(0, 5, 3, 3)]);
    assert_eq!(left[5 * 16 + 14], 0xffab_cdef);
    assert_eq!(right[5 * 16 + 2], 0xffab_cdef);
}

#[test]
fn cursor_plane_moves_and_hides_without_repainting_its_pixels() {
    use std::sync::Mutex;
    static MOVES: Mutex<Vec<Option<(u32, u32)>>> = Mutex::new(Vec::new());
    fn plane(position: Option<(u32, u32)>) -> bool {
        MOVES.lock().unwrap().push(position);
        position != Some((35, 21))
    }

    let mut pixels = [0u32; 64 * 64];
    let target = gfx::Framebuffer { base: pixels.as_mut_ptr() as u64, stride: 64, format: 1, mask: [0; 3] };
    let mut compositor = Compositor::new(64, 64, 0xff01_0101).unwrap();
    compositor.attach(target);
    compositor.add_cursor(12, 21).unwrap();
    compositor.set_cursor_plane(target, plane);
    compositor.frame();
    assert_eq!(pixels[21 * 64 + 12], 0xff01_0101);
    assert!(compositor.move_cursor(4, 0));
    assert_eq!(compositor.frame(), 0);
    compositor.show_cursor(false);
    assert_eq!(compositor.frame(), 0);
    compositor.show_cursor(true);
    assert!(compositor.move_cursor(19, 0));
    assert!(compositor.frame() > 0);
    assert_eq!(pixels[21 * 64 + 35], 0xffff_ffff);
    assert_eq!(*MOVES.lock().unwrap(), [Some((12, 21)), Some((16, 21)), None, Some((35, 21))]);
}

#[test]
fn host_copy_hint_excludes_glass_and_tracks_wallpaper_revisions() {
    use std::sync::Mutex;
    static HINTS: Mutex<Vec<(Rect, u64)>> = Mutex::new(Vec::new());
    fn present(_: Rect, opaque: Option<gfx::OpaqueRegion<'_>>) {
        if let Some(region) = opaque {
            HINTS.lock().unwrap().push((region.rect, region.revision));
        }
    }

    let mut pixels = [0u32; 128 * 128];
    let target = gfx::Framebuffer { base: pixels.as_mut_ptr() as u64, stride: 128, format: 1, mask: [0; 3] };
    let mut compositor = Compositor::new(128, 128, 0xff00_0000).unwrap();
    compositor.attach(target);
    compositor.set_scanout_flush(target, present, true);
    let wallpaper = compositor.add_surface(128, 128).unwrap();
    compositor.set_opaque_backdrop(wallpaper);
    let glass = compositor.add_surface(128, 128).unwrap();
    let overlay = compositor.surface_mut(glass).unwrap();
    overlay.z = 1;
    overlay.set_glass_material();
    overlay.fill_rect(Rect::new(0, 0, 128, 30), 0x807f_7f7f);
    for color in [0xff22_2222, 0xff33_3333] {
        compositor.surface_mut(wallpaper).unwrap().fill_rect(Rect::new(0, 0, 128, 128), color);
        compositor.frame();
    }
    let hints = HINTS.lock().unwrap();
    assert_eq!(hints.len(), 2);
    assert!(hints[0].0.y >= 30);
    assert_eq!(hints[0].0, hints[1].0);
    assert!(hints[1].1 > hints[0].1);
}
