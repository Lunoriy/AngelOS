//! Host tests for the terminal widget in `kernel/src/terminal/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the widget and the compositor core into one host
//! binary:
//!
//!   rustc --edition 2021 --test tests/terminal.rs -o build/terminal_test
//!   ./build/terminal_test
//!
//! It covers the text grid, wrapping at the right edge, the scroll at the last
//! row, the scrollback ring, the rounded-corner coverage, the background blend
//! over a known colour, the opaque text rule, the cursor and its damage
//! rectangle, the selection and the embedded font. One test renders a preview
//! image to `build/terminal-preview.ppm` with the real paint path.

#![allow(dead_code)]

extern crate alloc;

use alloc::format;
use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

#[path = "../kernel/src/terminal/mod.rs"]
mod terminal;

use gfx::{blend, blend_over, Compositor, Rect};
use terminal::{
    corner_coverage, font8x16, Cursor, Selection, Style, Terminal, ATTR_INVERSE, DEFAULT_ACCENT,
    DEFAULT_OPACITY, DEFAULT_RADIUS, SELECTION_ALPHA,
};

/// Desktop colour the widget is composed over. Deliberately not the widget's own
/// background, so a blend is visible in the numbers.
const DESKTOP: u32 = 0xFF08_0808;

/// A compositor with the widget as its only surface, composed once.
fn compose_widget(widget: &Terminal) -> Compositor {
    let mut compositor =
        Compositor::new(widget.width(), widget.height(), DESKTOP).expect("back buffer");
    let id = compositor.add_surface(widget.width(), widget.height()).expect("surface");
    if let Some(surface) = compositor.surface_mut(id) {
        widget.redraw(surface);
    }
    compositor.compose();
    compositor
}

/// A compositor whose single surface is painted but not composed, so a test can
/// look at the surface pixels before the composite.
fn surface_of(widget: &Terminal) -> (Compositor, u32) {
    let mut compositor =
        Compositor::new(widget.width(), widget.height(), DESKTOP).expect("back buffer");
    let id = compositor.add_surface(widget.width(), widget.height()).expect("surface");
    if let Some(surface) = compositor.surface_mut(id) {
        widget.redraw(surface);
    }
    (compositor, id)
}

fn widget(columns: u16, rows: u16) -> Terminal {
    Terminal::new(columns, rows, 8, Style::DEFAULT).expect("terminal")
}

// ---------------------------------------------------------------------------
// Grid and input
// ---------------------------------------------------------------------------

/// The grid comes out of the surface size and the glyph size, and the widget
/// reports the pixel size of that grid back.
#[test]
fn the_grid_follows_the_surface_size() {
    let widget = Terminal::for_surface(720, 400, 16, Style::DEFAULT).expect("terminal");
    let cell_w = gfx::font::MONO_WIDTH;
    let cell_h = gfx::font::MONO_HEIGHT;
    let columns = (720 - 16) / cell_w;
    let rows = (400 - 16) / cell_h;
    assert_eq!(widget.columns() as i32, columns);
    assert_eq!(widget.rows() as i32, rows);
    assert_eq!(widget.width(), columns * cell_w + 16);
    assert_eq!(widget.height(), rows * cell_h + 16);
    // A surface smaller than one cell has no grid at all.
    assert!(Terminal::for_surface(8, 8, 0, Style::DEFAULT).is_none());
    assert!(Terminal::new(0, 4, 0, Style::DEFAULT).is_none());
}

#[test]
fn tile_resize_keeps_visible_text() {
    let mut original = widget(8, 4);
    original.write_str("first\r\nsecond\r\nthird");
    let narrower = original.resized(6 * gfx::font::MONO_WIDTH + 16, 3 * gfx::font::MONO_HEIGHT + 16).unwrap();
    assert_eq!(narrower.columns(), 6);
    assert_eq!(narrower.rows(), 3);
    assert!((0..narrower.rows()).any(|row| narrower.row_text(row).starts_with("third")));
    assert_eq!(original.columns(), 8);
}

/// The right edge: a character in the last column stays in that column, and the
/// next character wraps to the following row. A row that is exactly full does
/// not spill a blank line.
#[test]
fn text_wraps_at_the_right_edge() {
    let mut terminal = widget(4, 3);
    terminal.write_str("abc");
    assert_eq!(terminal.cursor(), (0, 3));
    terminal.write_str("d");
    assert_eq!(terminal.cursor(), (0, 3), "the cursor never leaves the grid");
    assert_eq!(terminal.row_text(0), "abcd");
    assert_eq!(terminal.wraps(), 0);
    terminal.write_str("e");
    assert_eq!(terminal.wraps(), 1);
    assert_eq!(terminal.cursor(), (1, 1));
    assert_eq!(terminal.row_text(1), "e");
    // Fill the middle row and the last row; the scroll waits for the character
    // after the last cell of the last row.
    terminal.write_str("fgh");
    assert_eq!(terminal.row_text(1), "efgh");
    terminal.write_str("i");
    assert_eq!(terminal.cursor(), (2, 1));
    assert_eq!(terminal.scrolls(), 0);
    terminal.write_str("jkl");
    assert_eq!(terminal.scrolls(), 0);
    terminal.write_str("m");
    assert_eq!(terminal.scrolls(), 1);
    assert_eq!(terminal.cursor(), (2, 1));
}

#[test]
fn carriage_return_and_line_feed() {
    let mut terminal = widget(8, 3);
    terminal.write_str("abc");
    terminal.feed(b'\n');
    assert_eq!(terminal.cursor(), (1, 3));
    terminal.feed(b'\r');
    assert_eq!(terminal.cursor(), (1, 0));
    terminal.write_str("de");
    assert_eq!(terminal.row_text(0), "abc");
    assert_eq!(terminal.row_text(1), "de");
}

#[test]
fn backspace_moves_back_without_erasing() {
    let mut terminal = widget(8, 2);
    terminal.write_str("abc");
    terminal.feed(0x08);
    assert_eq!(terminal.cursor(), (0, 2));
    // The cell keeps its character; the next write replaces it.
    assert_eq!(terminal.cell(0, 2).ch, b'c');
    terminal.write_str("X");
    assert_eq!(terminal.row_text(0), "abX");
    // Backspace at column zero does not move onto the previous row.
    terminal.clear();
    terminal.feed(0x08);
    assert_eq!(terminal.cursor(), (0, 0));
}

#[test]
fn tab_advances_to_the_next_stop() {
    let mut terminal = widget(8, 2);
    terminal.feed(b'\t');
    assert_eq!(terminal.cursor(), (0, 4));
    // The next stop is past the right edge, so the tab wraps to the next row.
    terminal.feed(b'\t');
    assert_eq!(terminal.cursor(), (1, 0));
}

// ---------------------------------------------------------------------------
// Scrolling and scrollback
// ---------------------------------------------------------------------------

/// A line feed on the last row scrolls the grid and puts the top line into the
/// scrollback ring.
#[test]
fn the_last_row_scrolls_into_the_scrollback() {
    let mut terminal = widget(5, 2);
    terminal.write_str("aaaa\r\n");
    assert_eq!(terminal.cursor(), (1, 0));
    terminal.write_str("bbbb\r\n");
    assert_eq!(terminal.scrolls(), 1);
    assert_eq!(terminal.row_text(0), "bbbb");
    assert_eq!(terminal.row_text(1), "");
    assert_eq!(terminal.scrollback_text(0), "aaaa");
    assert_eq!(terminal.scrollback_lines(), 1);
    // The whole grid was damaged by the scroll.
    assert_eq!(terminal.damage(), Rect::new(0, 0, terminal.width(), terminal.height()));
}

/// The ring keeps the newest N lines and drops the oldest, whatever N is.
#[test]
fn the_scrollback_ring_keeps_the_newest_lines() {
    // One row, so every line feed scrolls exactly one line into the ring.
    let mut terminal = Terminal::new(5, 1, 3, Style::DEFAULT).expect("terminal");
    for line in ["one", "two", "three", "four", "five"] {
        terminal.write_str(line);
        terminal.write_str("\r\n");
    }
    assert_eq!(terminal.scrollback_lines(), 3);
    assert_eq!(terminal.scrollback_text(0), "five");
    assert_eq!(terminal.scrollback_text(1), "four");
    assert_eq!(terminal.scrollback_text(2), "three");
    assert_eq!(terminal.scrollback_text(3), "");
    assert_eq!(terminal.row_text(0), "");
    // A widget without scrollback history still works and stores nothing.
    let mut none = Terminal::new(5, 2, 0, Style::DEFAULT).expect("terminal");
    none.write_str("aaaaa\r\nbbbbb\r\n");
    assert_eq!(none.scrollback_lines(), 0);
    assert_eq!(none.scrollback_text(0), "");
}

/// The grid and the ring are two bytes per cell; the arithmetic is the number
/// the documentation quotes.
#[test]
fn the_memory_cost_is_the_documented_number() {
    let terminal = Terminal::new(96, 30, 512, Style::DEFAULT).expect("terminal");
    let grid = 96 * 30 * 2;
    let history = 512 * 96 * 2;
    assert_eq!(terminal.bytes(), grid + history);
    assert_eq!(grid, 5_760);
    assert_eq!(history, 98_304);
}

// ---------------------------------------------------------------------------
// Rounded corners and transparency
// ---------------------------------------------------------------------------

/// The corner of a 3x3 rectangle with radius 1 keeps 13 of 16 samples, which is
/// 207 of 255. The middle and the straight edges are fully covered.
#[test]
fn rounded_corner_coverage_on_a_three_by_three_grid() {
    assert_eq!(corner_coverage(1, 1, 0, 0, 3, 3, 1), 255);
    assert_eq!(corner_coverage(1, 0, 0, 0, 3, 3, 1), 255);
    assert_eq!(corner_coverage(0, 1, 0, 0, 3, 3, 1), 255);
    assert_eq!(corner_coverage(0, 0, 0, 0, 3, 3, 1), 207);
    assert_eq!(corner_coverage(2, 0, 0, 0, 3, 3, 1), 207);
    assert_eq!(corner_coverage(0, 2, 0, 0, 3, 3, 1), 207);
    assert_eq!(corner_coverage(2, 2, 0, 0, 3, 3, 1), 207);
    // Outside the rectangle there is no coverage at all.
    assert_eq!(corner_coverage(3, 1, 0, 0, 3, 3, 1), 0);
    assert_eq!(corner_coverage(1, 3, 0, 0, 3, 3, 1), 0);
    // A zero radius is a plain rectangle.
    assert_eq!(corner_coverage(0, 0, 0, 0, 3, 3, 0), 255);
}

/// The widget's corners must equal the compositor's own rounded fill pixel for
/// pixel, or a panel and the terminal on it would have two edge qualities.
#[test]
fn the_corner_sampling_matches_the_compositors_panel() {
    // A 3x1 grid at the current cell size.
    let width = 3 * gfx::font::MONO_WIDTH + 16;
    let height = gfx::font::MONO_HEIGHT + 16;
    let mut reference = Compositor::new(width, height, DESKTOP).expect("back buffer");
    let reference_id = reference.add_surface(width, height).expect("surface");
    if let Some(surface) = reference.surface_mut(reference_id) {
        surface.fill_round_rect(Rect::new(0, 0, width, height), 6, 0xFF33_6699);
    }
    let style = Style { background: 0x0033_6699, opacity: 255, radius: 6, ..Style::DEFAULT };
    let mut widget = Terminal::new(3, 1, 0, style).expect("terminal");
    widget.set_cursor_visible(false);
    let (compositor, id) = surface_of(&widget);
    let ours = compositor.surface(id).expect("surface");
    let theirs = reference.surface(reference_id).expect("surface");
    assert_eq!((ours.width, ours.height), (theirs.width, theirs.height));
    for y in 0..height {
        for x in 0..width {
            assert_eq!(
                ours.pixel(x, y),
                theirs.pixel(x, y),
                "pixel {},{} differs from the compositor's rounded fill",
                x,
                y
            );
        }
    }
}

/// The widget's own corner pixel is blended with partial alpha, not skipped and
/// not painted solid: the alpha of the corner is `opacity * coverage / 255`.
#[test]
fn the_widget_corner_is_blended_not_stepped() {
    let style = Style { radius: 4, ..Style::DEFAULT };
    let terminal = Terminal::new(8, 2, 0, style).expect("terminal");
    let (compositor, id) = surface_of(&terminal);
    let surface = compositor.surface(id).expect("surface");
    // The exact corner keeps no coverage, so it stays transparent.
    assert_eq!(surface.pixel(0, 0), 0);
    // One pixel into the shape keeps part of the samples: partial alpha.
    let corner = surface.pixel(1, 1);
    let alpha = (corner >> 24) as u8;
    assert!(alpha > 0, "the corner pixel must not be empty");
    assert!(alpha < DEFAULT_OPACITY, "the corner pixel must not be solid, got {}", alpha);
    // Far from the corner the background is the full widget opacity.
    let inside = surface.pixel(40, 40);
    assert_eq!((inside >> 24) as u8, DEFAULT_OPACITY);
}

/// A half-transparent background over a known colour is the compositor's
/// straight-alpha blend, computed here with the same function.
#[test]
fn a_half_transparent_background_blends_over_a_known_colour() {
    let style = Style { background: 0x0080_4020, opacity: 0x80, radius: 0, ..Style::DEFAULT };
    let mut terminal = Terminal::new(4, 2, 0, style).expect("terminal");
    terminal.write_str("ab");
    let compositor = compose_widget(&terminal);
    // Surface pixel: the background colour at the widget opacity.
    let expected = blend(DESKTOP, 0x8080_4020);
    assert_eq!(compositor.back_pixel(10, 10), Some(expected));
    assert_ne!(expected, DESKTOP);
    // Text is opaque at full coverage: it is the text colour itself, not a blend.
    let mut ink = None;
    for y in 8..8 + gfx::font::MONO_HEIGHT {
        for x in 8..8 + 2 * gfx::font::MONO_WIDTH {
            if compositor.back_pixel(x, y) == Some(style.text | 0xFF00_0000) {
                ink = Some((x, y));
            }
        }
    }
    assert!(ink.is_some(), "the glyph must be written opaque over the blend");
}

/// The default look: 88 % background, 12 px corners, white cursor and accent.
#[test]
fn the_default_style_is_the_documented_one() {
    assert_eq!(Style::DEFAULT.opacity, 224);
    assert_eq!(DEFAULT_OPACITY, 224);
    assert_eq!(Style::DEFAULT.radius, 12);
    assert_eq!(DEFAULT_RADIUS, 12);
    assert_eq!(Style::DEFAULT.accent, 0x00FF_FFFF);
    assert_eq!(DEFAULT_ACCENT, 0x00FF_FFFF);
    assert_eq!(Style::DEFAULT.cursor, Cursor::Block);
}

/// Painting the same rectangle twice must not darken it: the alpha of the
/// background is applied once per paint, not once per layer of paint.
#[test]
fn painting_twice_gives_the_same_pixels() {
    let mut terminal = widget(6, 2);
    terminal.write_str("abc");
    let (compositor, id) = surface_of(&terminal);
    let first: Vec<u32> = compositor.surface(id).expect("surface").pixels.clone();
    let mut compositor = compositor;
    if let Some(surface) = compositor.surface_mut(id) {
        terminal.redraw(surface);
    }
    let second = compositor.surface(id).expect("surface").pixels.clone();
    assert_eq!(first, second);
}

// ---------------------------------------------------------------------------
// Text, attributes, selection and cursor
// ---------------------------------------------------------------------------

#[test]
fn glyphs_are_written_opaque() {
    let mut terminal = widget(6, 2);
    terminal.write_str("H");
    let (compositor, id) = surface_of(&terminal);
    let surface = compositor.surface(id).expect("surface");
    let text = Style::DEFAULT.text | 0xFF00_0000;
    let blank_x = 8 + 5 * gfx::font::MONO_WIDTH + 2;
    let background = surface.pixel(blank_x, 9);
    let mut ink = 0;
    let mut partial = 0;
    for y in 8..8 + gfx::font::MONO_HEIGHT {
        for x in 8..8 + gfx::font::MONO_WIDTH {
            let pixel = surface.pixel(x, y);
            if pixel == text {
                ink += 1;
            } else if pixel != background && (pixel & 0x00FF_FFFF) != (background & 0x00FF_FFFF) && (pixel & 0x00FF_FFFF) != 0 {
                partial += 1;
            }
        }
    }
    // 'H' has full-coverage stroke pixels and anti-aliased edge pixels.
    assert!(ink >= 10, "expected the H glyph, found {} ink pixels", ink);
    assert!(partial > 10, "expected anti-aliased edges, found {} pixels", partial);
    // An empty cell is the background at the widget opacity, nothing else.
    assert_eq!((background >> 24) as u8, DEFAULT_OPACITY);
}

/// Inverse video swaps text and background inside one cell, and the attribute
/// byte is what carries it.
#[test]
fn inverse_video_swaps_the_cell_colours() {
    let mut terminal = widget(4, 1);
    terminal.write_str("a");
    assert!(terminal.set_attribute(0, 0, ATTR_INVERSE));
    assert!(terminal.cell(0, 0).has(ATTR_INVERSE));
    let (compositor, id) = surface_of(&terminal);
    let surface = compositor.surface(id).expect("surface");
    let solid = surface.pixel(10, 10);
    assert_eq!(solid, Style::DEFAULT.text | 0xFF00_0000);
}

/// The selection fill uses the accent colour at the documented alpha.
#[test]
fn the_selection_uses_the_accent_colour() {
    let mut terminal = widget(8, 3);
    terminal.write_str("hello");
    terminal.select(Some(Selection { row: 1, start: 1, end: 4 }));
    let expected_surface = blend_over(
        0xE010_1010,
        (DEFAULT_ACCENT & 0x00FF_FFFF) | ((SELECTION_ALPHA as u32) << 24),
    );
    let compositor = compose_widget(&terminal);
    // Row 1 is blank, so the selected cells hold nothing but the fill.
    let x = 8 + gfx::font::MONO_WIDTH + 4;
    let pixel = compositor.back_pixel(x, 8 + gfx::font::MONO_HEIGHT + 4).expect("pixel");
    assert_eq!(pixel, blend(DESKTOP, expected_surface));
    // The same column one row down is plain background.
    let plain = compositor.back_pixel(x, 8 + 2 * gfx::font::MONO_HEIGHT + 4).expect("pixel");
    assert_eq!(plain, blend(DESKTOP, 0xE010_1010));
}

/// A keystroke damages the old and the new cursor cell and nothing else, and a
/// blink step damages exactly one cell.
#[test]
fn the_cursor_damage_rectangle_is_one_cell() {
    let mut terminal = widget(10, 3);
    terminal.take_damage();
    terminal.write_str("a");
    assert_eq!(terminal.cursor(), (0, 1));
    // Cells 0 and 1 of row 0: two cells wide, one cell high.
    let w = gfx::font::MONO_WIDTH;
    let h = gfx::font::MONO_HEIGHT;
    assert_eq!(terminal.damage(), Rect::new(8, 8, 2 * w, h));
    terminal.take_damage();
    let blink = terminal.toggle_cursor();
    assert_eq!(blink, Rect::new(8 + w, 8, w, h));
    assert_eq!(terminal.damage(), blink);
    assert!(!terminal.cursor_visible());
    // Nothing to damage when the state does not change.
    assert_eq!(terminal.set_cursor_visible(false), Rect::EMPTY);
    let blink = terminal.set_cursor_visible(true);
    assert_eq!(blink, Rect::new(8 + w, 8, w, h));
}

/// The cursor is drawn in the accent colour, on top of the glyph in its cell.
#[test]
fn the_cursor_is_drawn_in_the_accent_colour() {
    let terminal = widget(4, 1);
    let compositor = compose_widget(&terminal);
    let accent = DEFAULT_ACCENT | 0xFF00_0000;
    assert_eq!(compositor.back_pixel(10, 10), Some(accent));
    // Hidden cursor: the cell is background again.
    let mut hidden = widget(4, 1);
    hidden.set_cursor_visible(false);
    let compositor = compose_widget(&hidden);
    assert_eq!(compositor.back_pixel(10, 10), Some(blend(DESKTOP, 0xE010_1010)));
}

#[test]
fn the_bar_cursor_covers_two_pixels() {
    let style = Style { cursor: Cursor::Bar, ..Style::DEFAULT };
    let mut terminal = Terminal::new(4, 1, 0, style).expect("terminal");
    terminal.write_str("ab");
    let rect = terminal.cursor_rect();
    assert_eq!(rect, Rect::new(8 + 2 * gfx::font::MONO_WIDTH, 8, 2, gfx::font::MONO_HEIGHT));
    let compositor = compose_widget(&terminal);
    let accent = DEFAULT_ACCENT | 0xFF00_0000;
    assert_eq!(compositor.back_pixel(8 + 2 * gfx::font::MONO_WIDTH, 10), Some(accent));
    assert_eq!(compositor.back_pixel(8 + 2 * gfx::font::MONO_WIDTH + 1, 10), Some(accent));
    // The rest of the cell is not the cursor.
    assert_ne!(compositor.back_pixel(8 + 3 * gfx::font::MONO_WIDTH, 10), Some(accent));
}

// ---------------------------------------------------------------------------
// Font
// ---------------------------------------------------------------------------

/// Every code in 33..126 has ink and fits the cell; the space is blank and a
/// control code has no glyph at all.
#[test]
fn the_font_covers_every_printable_character() {
    assert_eq!(font8x16::COUNT, 95);
    assert_eq!(font8x16::WIDTH, 8);
    assert_eq!(font8x16::HEIGHT, 16);
    assert_eq!(font8x16::GLYPHS.len(), 95 * 16);
    for code in 33..=126u8 {
        let glyph = font8x16::glyph(code);
        assert!(
            glyph.iter().any(|row| *row != 0),
            "glyph 0x{:02X} '{}' has no ink",
            code,
            code as char
        );
    }
    assert!(font8x16::glyph(b' ').iter().all(|row| *row == 0));
    assert!(font8x16::has_glyph(b' '));
    assert!(font8x16::has_glyph(b'~'));
    assert!(!font8x16::has_glyph(0x00));
    assert!(!font8x16::has_glyph(0x1B));
    assert!(!font8x16::has_glyph(0x7F));
    // A byte outside the table returns a blank cell, never a stray read.
    assert_eq!(font8x16::glyph(0xC3), [0u8; 16]);
}

/// The high-resolution atlases cover the same printable range, carry smooth
/// coverage values and have a usable advance for every glyph.
#[test]
fn high_resolution_font_has_smooth_coverage_and_advances() {
    for font in [gfx::font::ui(), gfx::font::mono(), gfx::font::display()] {
        assert!(font.width > 8 && font.height > 16);
        assert_eq!(font.count, 95);
        assert!(font.text_width("AngelOS!") > 0);
        for code in 33..=126u8 {
            assert!(font.cell_width(code) > 0, "glyph {} has no advance", code as char);
        }
    }
    // Anti-aliasing: the body atlas uses partial coverage, not just 0 and 255.
    let text = gfx::font::ui().text_width("Hamburgefonstiv");
    assert!(text > 60);
    let mut compositor = gfx::Compositor::new(240, 40, DESKTOP).unwrap();
    let id = compositor.add_surface(240, 40).unwrap();
    if let Some(surface) = compositor.surface_mut(id) {
        surface.fill_rect(Rect::new(0, 0, 240, 40), 0xFF00_0000);
        gfx::font::draw(surface, gfx::font::ui(), 4, 6, "AngelOS! 0123", 0xFFF2_F2F2);
        let mut partial = 0;
        for &pixel in &surface.pixels {
            let value = pixel & 0xFF;
            if value > 8 && value < 247 { partial += 1; }
        }
        assert!(partial > 20, "expected anti-aliased pixels, got {}", partial);
    }
}

// ---------------------------------------------------------------------------
// A rendered image, from the real paint path
// ---------------------------------------------------------------------------

fn write_ppm(compositor: &Compositor, path: &str) {
    let mut data = Vec::new();
    data.extend_from_slice(
        format!("P6\n{} {}\n255\n", compositor.width(), compositor.height()).as_bytes(),
    );
    for y in 0..compositor.height() {
        for x in 0..compositor.width() {
            let pixel = compositor.back_pixel(x, y).unwrap_or(0);
            data.push(((pixel >> 16) & 0xFF) as u8);
            data.push(((pixel >> 8) & 0xFF) as u8);
            data.push((pixel & 0xFF) as u8);
        }
    }
    let _ = std::fs::write(path, data);
}

/// Draw a widget the size of a small window over the desktop colour and write
/// the composed frame to `build/terminal-preview.ppm`.
#[test]
fn render_a_preview_image() {
    let mut terminal = Terminal::for_surface(704, 384, 64, Style::DEFAULT).expect("terminal");
    terminal.write_str(
        "angel terminal\r\n\
         \r\n\
         $ ls\r\n\
         docs  kernel  scripts  tests\r\n\
         $ cat notes.txt\r\n\
         background 88 % | corners 12 px | cursor #FFFFFF\r\n\
         font 13x20 anti-aliased, ASCII 32..126 | scrollback 512 lines\r\n\
         $ _",
    );
    let mut compositor = Compositor::new(752, 432, DESKTOP).expect("back buffer");
    // A striped wallpaper behind the widget, so the transparency is visible in
    // the image and not only in the numbers.
    let wallpaper = compositor.add_surface(752, 432).expect("wallpaper");
    if let Some(surface) = compositor.surface_mut(wallpaper) {
        surface.z = 1;
        let mut x = 0;
        let mut light = true;
        while x < 752 {
            let colour = if light { 0xFF3D_566B } else { 0xFF2C_3E4E };
            surface.fill_rect(Rect::new(x, 0, 24, 432), colour);
            x += 24;
            light = !light;
        }
    }
    let id = compositor.add_surface(terminal.width(), terminal.height()).expect("surface");
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = 24;
        surface.y = 24;
        surface.z = 10;
        terminal.redraw(surface);
    }
    assert!(compositor.compose() > 0);
    write_ppm(&compositor, "build/terminal-preview.ppm");
}

#[path = "../kernel/src/shell/ui.rs"]
mod shell_ui;

#[test]
fn shell_palette_survives_cell_storage() {
    use terminal::palette::*;
    let mut term = widget(10, 2);
    for (column, ink) in [NORMAL, ACCENT, DIM, ERROR, OK].into_iter().enumerate() {
        term.ink = ink;
        term.feed(b'A');
        assert_eq!(term.cell(0, column as u16).attr, ink);
    }
    let colour = |ink| rgb(ink, TEXT, BRIGHT);
    assert_eq!(colour(ACCENT), 0x00ff_ffff);
    assert_eq!(colour(NORMAL), terminal::DEFAULT_TEXT);
    assert!(colour(DIM) < colour(NORMAL));
    assert_eq!(colour(ERROR), BRIGHT);
    assert_eq!(colour(OK), TEXT);
    assert_eq!(shell_ui::status(true).0, OK);
    assert_eq!(shell_ui::status(false).0, ERROR);
}

#[test]
fn shell_prompt_is_plain_on_serial() {
    use shell_ui::Prompt;
    let root = Prompt { name: "root", path: "/root", root: true, layout: "US", ush: false };
    assert_eq!(root.to_string(), "[US] root@angelos:/root# ");
    let user = Prompt { name: "angel", path: "/tmp", root: false, layout: "DE", ush: true };
    assert_eq!(user.to_string(), "ush [DE] angel@angelos:/tmp$ ");
    for path in ["a".repeat(256), "é".repeat(128)] {
        let long = Prompt { path: &path, ..user }.to_string();
        assert!(long.len() <= 80 && long.starts_with("ush [DE] angel@angelos:..."));
        assert!(long.ends_with("$ "));
    }
}

#[test]
fn shell_banner_fits_eighty_columns() {
    for shell in ["angel", "angel-ush: ring 3"] {
        let banner = shell_ui::Banner("0.1.0", shell).to_string();
        let lines: Vec<_> = banner.lines().collect();
        assert_eq!(lines.len(), 17);
        assert!(lines.iter().all(|line| line.len() <= 80 && !line.contains('\x1b')));
        let mut screen = widget(80, 22);
        screen.write_str(&banner.replace('\n', "\r\n"));
        let mut left = 80usize;
        let mut right = 0usize;
        for (y, row) in lines[..15].iter().enumerate() {
            assert_eq!(screen.row_text(y as u16).trim_end(), *row);
            if let Some(first) = row.find(|ch: char| ch != ' ') {
                let last = row.rfind(|ch: char| ch != ' ').unwrap();
                assert!(first < 80 && last < 80);
                left = left.min(first);
                right = right.max(last);
            }
        }
        assert!(left < right && left.abs_diff(80 - right - 1) <= 2);
        assert!(lines[15].contains("AngelOS 0.1.0") && lines[15].ends_with(shell));
        assert!(lines[16].contains("help") && lines[16].contains("banner off"));
    }
}

fn contrast(foreground: u32, background: u32) -> f64 {
    fn luminance(value: u32) -> f64 {
        let channel = (value & 255) as f64 / 255.0;
        if channel <= 0.04045 { channel / 12.92 } else { ((channel + 0.055) / 1.055).powf(2.4) }
    }
    let a = luminance(foreground);
    let b = luminance(background);
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn first_shell_frame_has_readable_monochrome_ink() {
    use terminal::palette::{self, ACCENT, DIM, NORMAL};
    let main = include_str!("../kernel/src/main.rs");
    let init = main.find("terminal::platform::init()").expect("boot initializes terminal");
    let shell = main.rfind("sched::start_shell()").expect("shell handoff");
    assert!(init < shell, "terminal must exist before its first prompt");

    let style = Style::DEFAULT;
    assert_eq!(style.accent, palette::BRIGHT);
    for (label, attr) in [("prompt", ACCENT), ("banner", ACCENT), ("listing", NORMAL), ("hint", DIM)] {
        let ink = palette::rgb(attr, style.text, style.accent);
        assert!(contrast(ink, 0x0040_4040) >= 4.5, "{label} contrast");
    }
    let mut term = widget(80, 22);
    term.ink = ACCENT;
    term.write_str("root@angelos #\r\n");
    term.write_str(&shell_ui::Banner("0.1.0", "angel").to_string().replace('\n', "\r\n"));
    term.ink = NORMAL;
    term.write_str("help       Show commands\r\n");
    let frame = compose_widget(&term);
    for y in 0..term.height() {
        for x in 0..term.width() {
            let pixel = frame.back_pixel(x, y).unwrap();
            let red = (pixel >> 16) & 255;
            let green = (pixel >> 8) & 255;
            let blue = pixel & 255;
            assert_eq!((red, green), (green, blue), "coloured pixel at ({x},{y})");
        }
    }
    term.apply_sgr(0, 1);
    assert_eq!(term.ink, ACCENT);
    term.apply_sgr(0, 22);
    assert_eq!(term.ink, NORMAL);
}

#[test]
fn banner_off_restores_an_empty_terminal_frame() {
    let command = include_str!("../kernel/src/shell/part12.rs");
    assert!(command.contains("serial::write_str(\"\\x1b[2J\\x1b[H\")"));
    assert!(command.contains("terminal::platform::restore_layout()"));

    let mut term = widget(80, 22);
    term.write_str(&shell_ui::Banner("0.1.0", "angel").to_string().replace('\n', "\r\n"));
    assert_ne!(term.row_text(5).trim(), "");
    term.clear();
    assert_eq!(term.cursor(), (0, 0));
    let empty = widget(80, 22);
    let cleared = compose_widget(&term);
    let fresh = compose_widget(&empty);
    for y in 0..term.height() {
        for x in 0..term.width() {
            assert_eq!(cleared.back_pixel(x, y), fresh.back_pixel(x, y));
        }
    }
}

#[test]
fn terminal_frame_is_grayscale_with_opaque_glyphs() {
    let mut terminal = widget(12, 3);
    terminal.write_str("AngelOS!");
    let mut compositor = Compositor::new(terminal.width(), terminal.height(), gfx::BACKGROUND).unwrap();
    let id = compositor.add_surface(terminal.width(), terminal.height()).unwrap();
    terminal.redraw(compositor.surface_mut(id).unwrap());
    assert!(compositor.compose() > 0);
    let mut opaque_glyphs = 0;
    for y in 0..terminal.height() {
        for x in 0..terminal.width() {
            let pixel = compositor.back_pixel(x, y).unwrap();
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
            assert_eq!((pixel >> 8) & 255, pixel & 255);
            if compositor.surface(id).unwrap().pixel(x, y) == (terminal.style().text | 0xFF00_0000) {
                opaque_glyphs += 1;
            }
        }
    }
    assert!(opaque_glyphs > 0);
}
