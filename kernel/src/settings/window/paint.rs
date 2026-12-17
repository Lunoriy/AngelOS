//! Drawing the settings window: chrome, page list, rows and the preview.

use alloc::string::String;
use core::fmt::Write;

use crate::gfx;
use crate::gfx::{Rect, Surface};
use crate::settings::{self, Cursor, Page, Snapshot, DISPLAY_NOTE};
use crate::terminal::font8x16;

use super::{snapshot, BORDER, LIST_WIDTH, PAD, ROW_HEIGHT, TITLE, TITLE_HEIGHT};

/// Paint the window and present it.
pub fn draw(
    compositor: &mut gfx::Compositor,
    id: u32,
    cursor: &Cursor,
    current: &settings::Settings,
    note: &str,
) {
    let live = snapshot(current);
    let Some(surface) = compositor.surface_mut(id) else {
        return;
    };
    paint(surface, cursor, &live, note);
    compositor.invalidate_all();
    compositor.frame();
}

fn paint(surface: &mut Surface, cursor: &Cursor, live: &Snapshot, note: &str) {
    let width = surface.width;
    let height = surface.height;
    let accent = live.settings.accent;
    let radius = crate::gfx::desktop::corner_setting().radius();
    surface.pixels.fill(0);
    surface.shadow = true;
    surface.set_blur_radius(gfx::tokens::BLUR_RADIUS);
    // Frame, body and title bar.
    surface.fill_round_rect(Rect::new(0, 0, width, height), radius, gfx::tokens::FOCUS);
    surface.clear_rect(Rect::new(BORDER, BORDER, width - 2 * BORDER, height - 2 * BORDER));
    surface.fill_round_rect(
        Rect::new(BORDER, BORDER, width - 2 * BORDER, height - 2 * BORDER),
        (radius - BORDER).max(0),
        gfx::tokens::GLASS_TINT,
    );
    surface.clear_rect(Rect::new(BORDER, BORDER, width - 2 * BORDER, TITLE_HEIGHT));
    surface.fill_round_rect_corners(
        Rect::new(BORDER, BORDER, width - 2 * BORDER, TITLE_HEIGHT),
        (radius - BORDER).max(0),
        gfx::CORNER_TOP_LEFT | gfx::CORNER_TOP_RIGHT,
        0xE030_3030,
    );
    let title_width = TITLE.len() as i32 * font8x16::WIDTH;
    text(
        surface,
        BORDER + ((width - 2 * BORDER) - title_width) / 2,
        BORDER + (TITLE_HEIGHT - font8x16::HEIGHT) / 2,
        TITLE,
        0xFFFF_FFFF,
    );

    let top = BORDER + TITLE_HEIGHT + PAD;
    let list_height = height - top - PAD - 2 * font8x16::HEIGHT;
    surface.fill_round_rect(
        Rect::new(BORDER + PAD, top, LIST_WIDTH - PAD, list_height),
        8,
        accent.card(),
    );

    // Left list: every page, in the order of `settings::PAGES`.
    for (index, entry) in settings::PAGES.iter().enumerate() {
        let row_y = top + PAD + index as i32 * (font8x16::HEIGHT + 6);
        let selected = index == cursor.page;
        if selected {
            surface.fill_round_rect(
                Rect::new(BORDER + PAD, row_y - 3, LIST_WIDTH - PAD, font8x16::HEIGHT + 6),
                4,
                accent.selection(),
            );
        }
        let ink = if selected { 0xFFFF_FFFF } else { accent.ink() };
        text(surface, BORDER + PAD + 8, row_y, entry.title, ink);
    }

    // Right page: the page title, then one two-line row per control.
    let left = BORDER + LIST_WIDTH + PAD;
    let right_width = width - left - PAD;
    text(surface, left, top, settings::page_title(cursor.page()), gfx::tokens::PRIMARY);
    let rows = settings::controls(cursor.page());
    for (index, control) in rows.iter().enumerate() {
        let row_y = top + font8x16::HEIGHT + 10 + index as i32 * ROW_HEIGHT;
        let selected = index == cursor.row;
        if selected {
            surface.fill_round_rect(
                Rect::new(left - 4, row_y - 4, right_width + 8, ROW_HEIGHT - 4),
                4,
                accent.card(),
            );
        }
        let label_ink = if selected { accent.ink() } else { gfx::tokens::SECONDARY };
        let value_ink = if selected { accent.selection() } else { gfx::tokens::DISABLED };
        text(surface, left, row_y, control.label, label_ink);
        let value = settings::value(control, live);
        text(surface, left + PAD, row_y + font8x16::HEIGHT, &value, value_ink);
    }

    let note_y = top + font8x16::HEIGHT + 10 + rows.len() as i32 * ROW_HEIGHT + 4;
    if cursor.page() == Page::Appearance {
        preview(surface, left, note_y, right_width, live);
    } else if cursor.page() == Page::Display {
        text(surface, left, note_y, DISPLAY_NOTE, gfx::tokens::SECONDARY);
    }

    let status_y = height - PAD - 2 * font8x16::HEIGHT;
    text(surface, left, status_y, note, gfx::tokens::SECONDARY);
    text(
        surface,
        left,
        status_y + font8x16::HEIGHT,
        "up/down rows, left/right pages, Enter acts, Escape closes",
        gfx::tokens::DISABLED,
    );
}

/// The terminal transparency preview: the terminal background colour at the
/// exact opacity the widget will use, with two sample lines on it.
fn preview(surface: &mut Surface, x: i32, y: i32, width: i32, live: &Snapshot) {
    let height = font8x16::HEIGHT * 2;
    let alpha = live.settings.terminal_opacity() as u32;
    let background = (alpha << 24) | (crate::terminal::DEFAULT_BACKGROUND & 0x00FF_FFFF);
    surface.fill_round_rect(Rect::new(x, y, width, height), 6, background);
    text(
        surface,
        x + 6,
        y,
        "terminal preview",
        crate::terminal::DEFAULT_ACCENT | 0xFF00_0000,
    );
    let mut line = String::new();
    let _ = write!(line, "{} % transparent", live.settings.transparency);
    text(surface, x + 6, y + font8x16::HEIGHT, &line, 0xFFE6_E6E6);
}

/// One line of text with the terminal font. A byte the font does not have draws
/// nothing, so the grid never shifts.
fn text(surface: &mut Surface, x: i32, y: i32, line: &str, color: u32) {
    let mut column = 0i32;
    for byte in line.bytes() {
        if font8x16::has_glyph(byte) {
            let glyph = font8x16::glyph(byte);
            for (row, bits) in glyph.iter().enumerate() {
                if *bits == 0 {
                    continue;
                }
                for pixel in 0..font8x16::WIDTH {
                    let mask = 1 << (font8x16::WIDTH - 1 - pixel);
                    if *bits as i32 & mask != 0 {
                        surface.put(x + column * font8x16::WIDTH + pixel, y + row as i32, color);
                    }
                }
            }
        }
        column += 1;
    }
}
