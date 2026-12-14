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

#[path = "../kernel/src/console_router.rs"]
mod console_router;

use gfx::{blend, blend_over, Compositor, Rect};
use terminal::{
    font8x16, Cursor, Selection, Style, Terminal, ATTR_INVERSE, DEFAULT_ACCENT, DEFAULT_BORDER,
    DEFAULT_OPACITY, DEFAULT_RADIUS, DEFAULT_SCROLLBACK_LINES, PADDING, SELECTION_ALPHA,
    TITLE_HEIGHT,
};

/// Desktop colour the widget is composed over. Deliberately not the widget's own
/// background, so a blend is visible in the numbers.
const DESKTOP: u32 = 0xFF2A_2F_3A;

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
    assert_eq!(widget.columns(), 88);
    // The title bar comes off the top before the rows are counted.
    assert_eq!(widget.rows(), 22);
    assert_eq!(widget.width(), 88 * 8 + 16);
    assert_eq!(widget.height(), 22 * 16 + 16 + TITLE_HEIGHT);
    // A surface smaller than one cell has no grid at all.
    assert!(Terminal::for_surface(8, 8, 0, Style::DEFAULT).is_none());
    assert!(Terminal::new(0, 4, 0, Style::DEFAULT).is_none());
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

/// Text lands where the cursor is and moves it: the byte after a byte, which is
/// what makes command output accumulate instead of overwrite.
#[test]
fn text_appends_at_the_cursor_and_advances() {
    let mut terminal = widget(10, 2);
    terminal.write_str("ab");
    terminal.write_str("cd");
    assert_eq!(terminal.row_text(0), "abcd");
    assert_eq!(terminal.cursor(), (0, 4));
    assert_eq!(terminal.cell(0, 0).ch, b'a');
    assert_eq!(terminal.cell(0, 3).ch, b'd');
    terminal.write_str("\r\n");
    terminal.write_str("next");
    assert_eq!(terminal.row_text(1), "next");
    assert_eq!(terminal.row_text(0), "abcd");
}

/// A line longer than the grid wraps instead of running off the edge, and the
/// wrapped part is one screen row of the same line: the newline after it scrolls
/// exactly one row into history, with no blank line in between.
#[test]
fn a_wrapped_line_fills_its_rows_and_counts_as_one_line() {
    let mut terminal = widget(4, 3);
    terminal.write_str("abcdefgh");
    assert_eq!(terminal.wraps(), 1);
    assert_eq!(terminal.row_text(0), "abcd");
    assert_eq!(terminal.row_text(1), "efgh");
    terminal.write_str("\r\n");
    assert_eq!(terminal.scrolls(), 0);
    terminal.write_str("ijkl\r\n");
    assert_eq!(terminal.scrolls(), 1);
    assert_eq!(terminal.scrollback_lines(), 1);
    assert_eq!(terminal.scrollback_text(0), "abcd");
    assert_eq!(terminal.row_text(0), "efgh");
    assert_eq!(terminal.row_text(1), "ijkl");
    assert_eq!(terminal.row_text(2), "");
    // The continuation row is one row above the head of the line in the view.
    terminal.page_up();
    assert_eq!(terminal.view_row_text(0), "abcd");
    assert_eq!(terminal.view_row_text(1), "efgh");
}

/// The scrollback keeps at least 200 lines, and the oldest kept line is the one
/// 199 positions before the newest.
#[test]
fn the_scrollback_keeps_at_least_two_hundred_lines() {
    assert!(
        DEFAULT_SCROLLBACK_LINES >= 200,
        "the contract asks for 200 lines of scrollback, the default is {}",
        DEFAULT_SCROLLBACK_LINES
    );
    let mut terminal = Terminal::new(8, 1, 200, Style::DEFAULT).expect("terminal");
    for index in 0..250usize {
        let text = format!("l{}\r\n", index);
        terminal.write_str(&text);
    }
    assert_eq!(terminal.scrollback_lines(), 200);
    assert_eq!(terminal.scrollback_text(0), "l249");
    assert_eq!(terminal.scrollback_text(199), "l50");
    assert_eq!(terminal.scrollback_text(200), "");
}

/// Page Up walks back through the scrollback one screen at a time, stops at the
/// oldest kept line, and Page Down returns to the live grid; a byte of output
/// returns to the live grid as well.
#[test]
fn page_up_and_page_down_walk_the_scrollback() {
    let mut terminal = Terminal::new(5, 2, 8, Style::DEFAULT).expect("terminal");
    for line in ["one", "two", "three"] {
        terminal.write_str(line);
        terminal.write_str("\r\n");
    }
    assert_eq!(terminal.scrollback_lines(), 2);
    assert_eq!(terminal.view(), 0);
    assert_eq!(terminal.view_row_text(0), "three");
    assert!(terminal.page_up());
    assert_eq!(terminal.view(), 1);
    assert_eq!(terminal.view_row_text(0), "two");
    assert_eq!(terminal.view_row_text(1), "three");
    assert!(terminal.page_up());
    assert_eq!(terminal.view(), 2);
    assert_eq!(terminal.view_row_text(0), "one");
    assert_eq!(terminal.view_row_text(1), "two");
    // The oldest kept line is the end of the history.
    assert!(!terminal.page_up());
    assert_eq!(terminal.view(), 2);
    assert!(terminal.page_down());
    assert_eq!(terminal.view(), 1);
    assert_eq!(terminal.view_row_text(0), "two");
    assert!(terminal.page_down());
    assert_eq!(terminal.view(), 0);
    assert_eq!(terminal.view_row_text(0), "three");
    // Already live: nothing moves and the call says so.
    assert!(!terminal.page_down());
    // A byte of output belongs at the bottom, so it leaves the history view.
    terminal.page_up();
    assert_eq!(terminal.view(), 1);
    terminal.write_str("x");
    assert_eq!(terminal.view(), 0);
}

/// Backspace at the first column of a wrapped line stays on that row: it does
/// not jump to the end of the row above and does not erase that row's last cell.
#[test]
fn backspace_at_the_start_of_a_wrapped_line_stays_on_that_row() {
    let mut terminal = widget(4, 3);
    terminal.write_str("abcde");
    assert_eq!(terminal.wraps(), 1);
    assert_eq!(terminal.cursor(), (1, 1));
    terminal.feed(0x08);
    assert_eq!(terminal.cursor(), (1, 0));
    terminal.feed(0x08);
    assert_eq!(terminal.cursor(), (1, 0));
    assert_eq!(terminal.row_text(0), "abcd");
    // The cell under the cursor is replaced, so the line can be edited there.
    terminal.write_str("X");
    assert_eq!(terminal.row_text(1), "X");
}

// ---------------------------------------------------------------------------
// Rounded corners and transparency
// ---------------------------------------------------------------------------

/// The frame ring and the title bar are part of the window, not of the grid: the
/// bar sits above the first cell, and the ring is the border colour at the
/// widget opacity.
#[test]
fn the_title_bar_and_frame_sit_above_the_grid() {
    let terminal = Terminal::new(8, 2, 0, Style::DEFAULT).expect("terminal");
    assert_eq!(terminal.title(), "angelos");
    assert_eq!(terminal.height(), 2 * 16 + 16 + TITLE_HEIGHT);
    assert_eq!(
        terminal.cell_rect(0, 0),
        Rect::new(PADDING, PADDING + TITLE_HEIGHT, 8, 16)
    );
    assert_eq!(terminal.content_rect().y, PADDING + TITLE_HEIGHT);
    let (compositor, id) = surface_of(&terminal);
    let surface = compositor.surface(id).expect("surface");
    // The frame is a hairline on the straight edge, and the body inside it is
    // the background colour at the widget opacity.
    let body = ((DEFAULT_OPACITY as u32) << 24) | 0x0010_1418;
    let frame = surface.pixel(0, terminal.height() / 2);
    assert_ne!(frame, body, "the frame must stand out from the body");
    assert!((frame & 0x00FF_FFFF) != 0x0010_1418);
    assert_eq!(surface.pixel(4, terminal.height() / 2), body);
    // The border constant is what the frame is drawn with.
    assert_ne!(DEFAULT_BORDER & 0x00FF_FFFF, 0x0010_1418);
    // The bar has its own colour and the title is drawn on it in text colour.
    assert_ne!(surface.pixel(terminal.width() / 2, PADDING + 1), body);
    let mut ink = 0;
    for y in PADDING..PADDING + TITLE_HEIGHT {
        for x in PADDING..terminal.width() - PADDING {
            if surface.pixel(x, y) == Style::DEFAULT.text | 0xFF00_0000 {
                ink += 1;
            }
        }
    }
    assert!(ink > 20, "the title must be drawn, found {} ink pixels", ink);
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
    assert_eq!(compositor.back_pixel(36, 40), Some(expected));
    assert_ne!(expected, DESKTOP);
    // Text is opaque: it is the text colour itself, not a blend.
    let mut ink = None;
    for y in 8 + TITLE_HEIGHT..8 + TITLE_HEIGHT + 16 {
        for x in 8..24 {
            if compositor.back_pixel(x, y) == Some(style.text | 0xFF00_0000) {
                ink = Some((x, y));
            }
        }
    }
    assert!(ink.is_some(), "the glyph must be written opaque over the blend");
}

/// The default look: 88 % background, 12 px corners, amber accent.
#[test]
fn the_default_style_is_the_documented_one() {
    assert_eq!(Style::DEFAULT.opacity, 224);
    assert_eq!(DEFAULT_OPACITY, 224);
    assert_eq!(Style::DEFAULT.radius, 12);
    assert_eq!(DEFAULT_RADIUS, 12);
    assert_eq!(Style::DEFAULT.accent, 0x00FF_C14D);
    assert_eq!(DEFAULT_ACCENT, 0x00FF_C14D);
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
    let mut ink = 0;
    for y in 0..32 {
        for x in 0..48 {
            if surface.pixel(x, y) == text {
                ink += 1;
            }
        }
    }
    // 'H' has three vertical strokes and one crossbar: more than a few pixels.
    assert!(ink > 20, "expected the H glyph, found {} ink pixels", ink);
    // The cell is otherwise the background at the widget opacity, nothing else.
    assert_eq!((surface.pixel(40, 40) >> 24) as u8, DEFAULT_OPACITY);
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
    // The top-right corner of the cell: the block, and no glyph ink on it.
    let solid = surface.pixel(15, 8 + TITLE_HEIGHT);
    assert_eq!(solid, Style::DEFAULT.text | 0xFF00_0000);
}

/// The selection fill uses the accent colour at the documented alpha.
#[test]
fn the_selection_uses_the_accent_colour() {
    let mut terminal = widget(8, 3);
    terminal.write_str("hello");
    terminal.select(Some(Selection { row: 1, start: 1, end: 4 }));
    let expected_surface = blend_over(
        0xE010_1418,
        (DEFAULT_ACCENT & 0x00FF_FFFF) | ((SELECTION_ALPHA as u32) << 24),
    );
    let compositor = compose_widget(&terminal);
    // Row 1 is blank, so the selected cells hold nothing but the fill.
    let pixel = compositor
        .back_pixel(8 + 8 + 4, 8 + TITLE_HEIGHT + 16 + 4)
        .expect("pixel");
    assert_eq!(pixel, blend(DESKTOP, expected_surface));
    // The same column one row down is plain background.
    let plain = compositor
        .back_pixel(8 + 8 + 4, 8 + TITLE_HEIGHT + 32 + 4)
        .expect("pixel");
    assert_eq!(plain, blend(DESKTOP, 0xE010_1418));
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
    assert_eq!(terminal.damage(), Rect::new(8, 8 + TITLE_HEIGHT, 16, 16));
    terminal.take_damage();
    let blink = terminal.toggle_cursor();
    assert_eq!(blink, Rect::new(16, 8 + TITLE_HEIGHT, 8, 16));
    assert_eq!(terminal.damage(), blink);
    assert!(!terminal.cursor_visible());
    // Nothing to damage when the state does not change.
    assert_eq!(terminal.set_cursor_visible(false), Rect::EMPTY);
    let blink = terminal.set_cursor_visible(true);
    assert_eq!(blink, Rect::new(16, 8 + TITLE_HEIGHT, 8, 16));
}

/// The cursor is drawn in the accent colour, on top of the glyph in its cell.
#[test]
fn the_cursor_is_drawn_in_the_accent_colour() {
    let terminal = widget(4, 1);
    let compositor = compose_widget(&terminal);
    let accent = DEFAULT_ACCENT | 0xFF00_0000;
    assert_eq!(compositor.back_pixel(10, 8 + TITLE_HEIGHT + 2), Some(accent));
    // Hidden cursor: the cell is background again.
    let mut hidden = widget(4, 1);
    hidden.set_cursor_visible(false);
    let compositor = compose_widget(&hidden);
    assert_eq!(
        compositor.back_pixel(10, 8 + TITLE_HEIGHT + 2),
        Some(blend(DESKTOP, 0xE010_1418))
    );
}

#[test]
fn the_bar_cursor_covers_two_pixels() {
    let style = Style { cursor: Cursor::Bar, ..Style::DEFAULT };
    let mut terminal = Terminal::new(4, 1, 0, style).expect("terminal");
    terminal.write_str("ab");
    let rect = terminal.cursor_rect();
    assert_eq!(rect, Rect::new(8 + 2 * 8, 8 + TITLE_HEIGHT, 2, 16));
    let compositor = compose_widget(&terminal);
    let accent = DEFAULT_ACCENT | 0xFF00_0000;
    assert_eq!(compositor.back_pixel(24, 8 + TITLE_HEIGHT + 2), Some(accent));
    assert_eq!(compositor.back_pixel(25, 8 + TITLE_HEIGHT + 2), Some(accent));
    // The rest of the cell is not the cursor.
    assert_ne!(compositor.back_pixel(28, 8 + TITLE_HEIGHT + 2), Some(accent));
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
         background 88 % | corners 12 px | accent #FFC14D\r\n\
         font 8x16, ASCII 32..126 | scrollback 512 lines\r\n\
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

// ---------------------------------------------------------------------------
// Output routing and the console fallback
// ---------------------------------------------------------------------------

/// Console stand-in for the router: it records what a machine without a
/// compositor would print.
struct RecordingConsole {
    text: alloc::string::String,
}

impl console_router::Console for RecordingConsole {
    fn write_str(&mut self, text: &str) {
        self.text.push_str(text);
    }
}

/// No widget: the text lands on the console and the call does not panic. This
/// is the path a failed `terminal::platform::init` leaves the shell on, so the
/// screen is never left black.
#[test]
fn no_widget_keeps_the_console_path() {
    let mut console = RecordingConsole {
        text: alloc::string::String::new(),
    };
    let mut none: Option<Terminal> = None;
    let routed = console_router::route(none.as_mut(), &mut console, "angelos:/# ls\n");
    assert!(!routed, "the router must report the console path");
    assert_eq!(console.text, "angelos:/# ls\n");
}

/// A widget takes the text and the console stays empty.
#[test]
fn a_widget_takes_the_output_before_the_console() {
    let mut terminal = widget(16, 4);
    let mut console = RecordingConsole {
        text: alloc::string::String::new(),
    };
    let routed = console_router::route(Some(&mut terminal), &mut console, "ok");
    assert!(routed, "the router must report the widget path");
    assert!(console.text.is_empty());
    assert_eq!(terminal.row_text(0), "ok");
    assert_eq!(terminal.cursor(), (0, 2));
}
