//! Boot menu renderer and configuration parser.
//!
//! The menu is drawn from code with the shipped 13x15 font, in the same dark
//! palette as the splash and login screens. Every entry point returns `false`
//! or `None` on a bad surface or malformed font, so the loader can fall back to
//! the normal start with no delay.

use angel_bootinfo::Screen;

pub const BACKGROUND: u32 = 0x0008_0808;
pub const ACCENT: u32 = 0x00F2_F2F2;
const TITLE_COLOR: u32 = 0x00F2_F2F2;
const ROW_TEXT: u32 = 0x00B0_B0B0;
const MUTED: u32 = 0x0073_7373;
const ROW_SELECTED: u32 = 0x0038_3838;
const TRACK: u32 = 0x0030_3030;

const TITLE: &[u8] = b"AngelOS!";
const HINT: &[u8] = b"Arrow keys and Enter, or number keys 1-3";
const FONT: &[u8] = include_bytes!("../../../assets/font/angel-13x15.fnt");
const FONT_MAGIC: &[u8; 8] = b"ANGLFONT";
const FONT_HEADER: usize = 12;

const MIN_WIDTH: u32 = 480;
const MIN_HEIGHT: u32 = 320;

pub const MODE_COUNT: usize = 3;
pub const COUNTDOWN_SECONDS: u32 = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BootMode {
    Normal = 0,
    NoSplash = 1,
    Serial = 2,
}

impl BootMode {
    pub fn from_index(index: usize) -> Option<BootMode> {
        match index {
            0 => Some(BootMode::Normal),
            1 => Some(BootMode::NoSplash),
            2 => Some(BootMode::Serial),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn title(self) -> &'static str {
        match self {
            BootMode::Normal => "AngelOS!",
            BootMode::NoSplash => "AngelOS!, no splash",
            BootMode::Serial => "Serial console",
        }
    }

    pub fn log_name(self) -> &'static str {
        match self {
            BootMode::Normal => "normal",
            BootMode::NoSplash => "no-splash",
            BootMode::Serial => "serial-console",
        }
    }

    pub fn config_bytes(self) -> &'static [u8] {
        match self {
            BootMode::Normal => b"mode=normal\n",
            BootMode::NoSplash => b"mode=no-splash\n",
            BootMode::Serial => b"mode=serial\n",
        }
    }
}

pub enum MenuKey {
    Up,
    Down,
    Confirm,
    Pick(usize),
    Other,
}

/// Decode one firmware key stroke. Only the arrow keys, Enter and 1-3 have a
/// menu meaning; every other key is still a "key pressed" event for the
/// loader, which stops the countdown.
pub fn decode_key(scan: u16, unicode: u16) -> MenuKey {
    match scan {
        0x01 => return MenuKey::Up,
        0x02 => return MenuKey::Down,
        _ => {}
    }
    if unicode == 0x0D || unicode == 0x0A || scan == 0x0D {
        return MenuKey::Confirm;
    }
    match unicode {
        c if c == '1' as u16 => MenuKey::Pick(0),
        c if c == '2' as u16 => MenuKey::Pick(1),
        c if c == '3' as u16 => MenuKey::Pick(2),
        _ => MenuKey::Other,
    }
}

/// Parse `mode=normal`, `mode=no-splash` or `mode=serial` from the small
/// configuration file. Unknown or damaged content yields `None`.
pub fn parse_config(bytes: &[u8]) -> Option<BootMode> {
    for line in bytes.split(|&byte| byte == b'\n') {
        let mut text = line;
        while let Some((&first, rest)) = text.split_first() {
            if first == b' ' || first == b'\t' || first == b'\r' {
                text = rest;
            } else {
                break;
            }
        }
        while let Some((&last, rest)) = text.split_last() {
            if last == b' ' || last == b'\t' || last == b'\r' {
                text = rest;
            } else {
                break;
            }
        }
        let Some(value) = text.strip_prefix(b"mode=") else {
            continue;
        };
        if value == b"normal" {
            return Some(BootMode::Normal);
        }
        if value == b"no-splash" || value == b"nosplash" {
            return Some(BootMode::NoSplash);
        }
        if value == b"serial" || value == b"serial-console" {
            return Some(BootMode::Serial);
        }
    }
    None
}

pub fn available(screen: &Screen) -> bool {
    if !screen.valid
        || screen.base == 0
        || screen.width < MIN_WIDTH
        || screen.height < MIN_HEIGHT
        || screen.stride < screen.width
        || screen.bytes == 0
        || screen.format > 2
    {
        return false;
    }
    if screen.format == 2 {
        let [red, green, blue] = screen.mask;
        if red == 0
            || green == 0
            || blue == 0
            || red & green != 0
            || red & blue != 0
            || green & blue != 0
        {
            return false;
        }
    }
    let Some(pixels) = (screen.stride as u64).checked_mul(screen.height as u64) else {
        return false;
    };
    let Some(bytes) = pixels.checked_mul(4) else {
        return false;
    };
    bytes <= screen.bytes && screen.base.checked_add(bytes).is_some()
}

#[derive(Clone, Copy)]
struct Font {
    width: i64,
    height: i64,
    first: u8,
    count: u8,
    pixels: &'static [u8],
}

fn load_font() -> Option<Font> {
    if FONT.len() < FONT_HEADER || FONT[..8] != FONT_MAGIC[..] {
        return None;
    }
    let width = FONT[8] as u32;
    let height = FONT[9] as u32;
    let first = FONT[10];
    let count = FONT[11];
    if width == 0 || height == 0 || count == 0 || width > 64 || height > 64 {
        return None;
    }
    let expected = FONT_HEADER as u64 + count as u64 * width as u64 * height as u64;
    if FONT.len() as u64 != expected {
        return None;
    }
    Some(Font {
        width: width as i64,
        height: height as i64,
        first,
        count,
        pixels: &FONT[FONT_HEADER..],
    })
}

struct Layout {
    scale: i64,
    title_scale: i64,
    mark_radius: i64,
    mark_center_y: i64,
    title_top: i64,
    title_left: i64,
    rows_top: i64,
    row_left: i64,
    row_width: i64,
    row_height: i64,
    row_gap: i64,
    hint_top: i64,
    hint_left: i64,
    hint_scale: i64,
    count_top: i64,
    count_left: i64,
    count_strip_top: i64,
    bar_top: i64,
    bar_left: i64,
    bar_segment: i64,
    bar_gap: i64,
    bar_height: i64,
}

fn layout(screen: &Screen, font: Font) -> Layout {
    let w = screen.width as i64;
    let h = screen.height as i64;
    let scale = if h >= 600 && w >= 900 { 2 } else { 1 };
    let title_scale = if h >= 600 && w >= 900 {
        3
    } else if w >= 480 {
        2
    } else {
        1
    };
    let title_width = font.width * TITLE.len() as i64 * title_scale;
    let title_height = font.height * title_scale;
    let margin = (h * 7 / 100).max(8);
    let mark_radius = (title_height * 24 / 100).max(6);
    let mark_center_y = margin + mark_radius;
    let title_top = mark_center_y + mark_radius + (title_height * 18 / 100).max(6);

    let text_height = font.height * scale;
    let row_height = text_height + 14 * scale;
    let row_gap = 6 * scale;
    let rows_top = title_top + title_height + (title_height * 42 / 100).max(14);
    let longest = BootMode::NoSplash.title().len();
    let row_width = (font.width * longest as i64 + 62) * scale;
    let row_width = row_width.min(w - 16 * scale).max(font.width * 6 * scale);
    let row_left = (w - row_width) / 2;

    let rows_bottom = rows_top + MODE_COUNT as i64 * row_height + (MODE_COUNT as i64 - 1) * row_gap;
    let hint_top = rows_bottom + (20 * scale).max(10);
    let hint_scale = if font.width * HINT.len() as i64 * scale + 8 <= w {
        scale
    } else {
        1
    };
    let hint_width = font.width * HINT.len() as i64 * hint_scale;
    let hint_left = ((w - hint_width) / 2).max(4);

    let bar_height = (3 * scale).max(2);
    let count_gap = (8 * scale).max(4);
    let count_top = hint_top + text_height + (26 * scale).max(16);
    let bar_top = count_top + text_height + count_gap;
    let bar_segment = (38 * scale).max(18);
    let bar_gap = (6 * scale).max(3);
    let bar_width = (COUNTDOWN_SECONDS as i64) * bar_segment + (COUNTDOWN_SECONDS as i64 - 1) * bar_gap;
    let bar_left = ((w - bar_width) / 2).max(4);
    let count_text = b"Starting in 5 s";
    let count_width = font.width * count_text.len() as i64 * scale;
    let count_left = ((w - count_width) / 2).max(4);

    Layout {
        scale,
        title_scale,
        mark_radius,
        mark_center_y,
        title_top,
        title_left: ((w - title_width) / 2).max(0),
        rows_top,
        row_left,
        row_width,
        row_height,
        row_gap,
        hint_top,
        hint_left,
        hint_scale,
        count_top,
        count_left,
        count_strip_top: (count_top - 6 * scale).max(0),
        bar_top,
        bar_left,
        bar_segment,
        bar_gap,
        bar_height,
    }
}

/// Paint the complete menu. Returns `false` when the surface or font is not
/// usable, without writing any pixel.
pub fn draw(screen: &Screen, selected: usize, remaining_secs: u32, stopped: bool) -> bool {
    if !available(screen) {
        return false;
    }
    let Some(font) = load_font() else {
        return false;
    };
    let layout = layout(screen, font);
    fill_screen(screen, BACKGROUND);
    draw_mark(screen, &layout);
    draw_text(
        screen,
        font,
        TITLE,
        layout.title_left,
        layout.title_top,
        layout.title_scale,
        TITLE_COLOR,
        BACKGROUND,
    );
    // Short accent rule under the title.
    let rule_width = (layout.scale * 56).max(28);
    let rule_height = (layout.scale * 2).max(1);
    let rule_left = ((screen.width as i64 - rule_width) / 2).max(0);
    let rule_top = layout.title_top + font.height * layout.title_scale + 4;
    fill_rect(screen, rule_left, rule_top, rule_width, rule_height, ACCENT);

    let mut index = 0usize;
    while index < MODE_COUNT {
        let top = layout.rows_top + index as i64 * (layout.row_height + layout.row_gap);
        let is_selected = index == selected;
        if is_selected {
            fill_rect(screen, layout.row_left, top, layout.row_width, layout.row_height, ROW_SELECTED);
            let bar_width = (5 * layout.scale).max(3);
            fill_rect(screen, layout.row_left, top, bar_width, layout.row_height, ACCENT);
        }
        let mode = BootMode::from_index(index);
        if let Some(mode) = mode {
            let text_color = if is_selected { ACCENT } else { ROW_TEXT };
            let row_bg = if is_selected { ROW_SELECTED } else { BACKGROUND };
            let text_left = layout.row_left + 18 * layout.scale;
            let text_top = top + (layout.row_height - font.height * layout.scale) / 2;
            draw_text(screen, font, mode.title().as_bytes(), text_left, text_top, layout.scale, text_color, row_bg);
            let number = [b'1' + index as u8];
            let number_left = layout.row_left + layout.row_width - 20 * layout.scale;
            draw_text(screen, font, &number, number_left, text_top, layout.scale, text_color, row_bg);
        }
        index += 1;
    }

    draw_text(
        screen,
        font,
        HINT,
        layout.hint_left,
        layout.hint_top,
        layout.hint_scale,
        MUTED,
        BACKGROUND,
    );
    paint_countdown(screen, font, &layout, remaining_secs, stopped);
    true
}

/// Repaint only the countdown strip; used for each one-second tick.
pub fn draw_countdown(screen: &Screen, remaining_secs: u32, stopped: bool) -> bool {
    if !available(screen) {
        return false;
    }
    let Some(font) = load_font() else {
        return false;
    };
    let layout = layout(screen, font);
    paint_countdown(screen, font, &layout, remaining_secs, stopped);
    true
}

fn paint_countdown(screen: &Screen, font: Font, layout: &Layout, remaining_secs: u32, stopped: bool) {
    let strip_height = (screen.height as i64 - layout.count_strip_top).max(0);
    fill_rect(screen, 0, layout.count_strip_top, screen.width as i64, strip_height, BACKGROUND);
    let count_text: &[u8];
    let mut text = [0u8; 24];
    if stopped {
        count_text = b"Countdown stopped";
    } else {
        let mut value = remaining_secs.min(COUNTDOWN_SECONDS);
        text[..12].copy_from_slice(b"Starting in ");
        if value == 0 {
            value = 1;
        }
        text[12] = b'0' + value as u8;
        text[13] = b' ';
        text[14] = b's';
        count_text = &text[..15];
    }
    let text_width = font.width * count_text.len() as i64 * layout.scale;
    let text_left = ((screen.width as i64 - text_width) / 2).max(4);
    draw_text(
        screen,
        font,
        count_text,
        text_left,
        layout.count_top,
        layout.scale,
        ACCENT,
        BACKGROUND,
    );
    let mut index = 0u32;
    while index < COUNTDOWN_SECONDS {
        let left = layout.bar_left + index as i64 * (layout.bar_segment + layout.bar_gap);
        let filled = !stopped && index < remaining_secs.min(COUNTDOWN_SECONDS);
        let color = if filled { ACCENT } else { TRACK };
        fill_rect(screen, left, layout.bar_top, layout.bar_segment, layout.bar_height, color);
        index += 1;
    }
}

fn draw_mark(screen: &Screen, layout: &Layout) {
    let cx = screen.width as i64 / 2;
    fill_diamond(screen, cx, layout.mark_center_y, layout.mark_radius, ACCENT);
    fill_diamond(screen, cx, layout.mark_center_y, layout.mark_radius * 54 / 100, BACKGROUND);
    fill_diamond(screen, cx, layout.mark_center_y, layout.mark_radius * 22 / 100, ACCENT);
}

fn draw_text(
    screen: &Screen,
    font: Font,
    text: &[u8],
    left: i64,
    top: i64,
    scale: i64,
    color: u32,
    background: u32,
) {
    let glyph_bytes = (font.width * font.height) as usize;
    let mut column = 0i64;
    for &byte in text {
        if byte >= font.first && byte < font.first.saturating_add(font.count) {
            let glyph = (byte - font.first) as usize;
            let origin_x = left + column * font.width * scale;
            let mut row = 0i64;
            while row < font.height {
                let mut x = 0i64;
                while x < font.width {
                    let index = glyph * glyph_bytes + (row * font.width + x) as usize;
                    if let Some(&alpha) = font.pixels.get(index) {
                        if alpha != 0 {
                            let blended = blend(background, color, alpha);
                            fill_rect(
                                screen,
                                origin_x + x * scale,
                                top + row * scale,
                                scale,
                                scale,
                                blended,
                            );
                        }
                    }
                    x += 1;
                }
                row += 1;
            }
        }
        column += 1;
    }
}

fn fill_rect(screen: &Screen, left: i64, top: i64, width: i64, height: i64, rgb: u32) {
    if width <= 0 || height <= 0 {
        return;
    }
    let raw = encode(screen, rgb);
    let right = (left + width).min(screen.width as i64);
    let bottom = (top + height).min(screen.height as i64);
    let mut y = top.max(0);
    while y < bottom {
        let mut x = left.max(0);
        while x < right {
            write_pixel(screen, x as u32, y as u32, raw);
            x += 1;
        }
        y += 1;
    }
}

fn fill_diamond(screen: &Screen, cx: i64, cy: i64, radius: i64, rgb: u32) {
    if radius <= 0 {
        return;
    }
    let raw = encode(screen, rgb);
    let mut dy = -radius;
    while dy <= radius {
        let half = radius - dy.abs();
        let y = cy + dy;
        if y >= 0 && y < screen.height as i64 {
            let mut x = cx - half;
            let end = cx + half;
            while x <= end {
                if x >= 0 && x < screen.width as i64 {
                    write_pixel(screen, x as u32, y as u32, raw);
                }
                x += 1;
            }
        }
        dy += 1;
    }
}

fn fill_screen(screen: &Screen, rgb: u32) {
    let raw = encode(screen, rgb);
    let stride = screen.stride as u64;
    let mut y = 0u32;
    while y < screen.height {
        let row = screen.base + y as u64 * stride * 4;
        let mut x = 0u32;
        while x < screen.stride {
            let address = row + x as u64 * 4;
            // SAFETY: `available` verified stride * height * 4 fits inside the
            // surface length and the address space.
            unsafe {
                core::ptr::write_volatile(address as *mut u32, raw);
            }
            x += 1;
        }
        y += 1;
    }
}

fn write_pixel(screen: &Screen, x: u32, y: u32, raw: u32) {
    if x >= screen.width || y >= screen.height {
        return;
    }
    let offset = (y as u64 * screen.stride as u64 + x as u64) * 4;
    // SAFETY: `x` and `y` are inside the visible area and `available`
    // verified the full stride range.
    unsafe {
        core::ptr::write_volatile((screen.base + offset) as *mut u32, raw);
    }
}

fn blend(background: u32, foreground: u32, alpha: u8) -> u32 {
    if alpha == 255 {
        return foreground & 0x00FF_FFFF;
    }
    let base = alpha as u32;
    let inverse = 255 - base;
    let red = ((((foreground >> 16) & 0xFF) * base + ((background >> 16) & 0xFF) * inverse + 127) / 255) & 0xFF;
    let green = ((((foreground >> 8) & 0xFF) * base + ((background >> 8) & 0xFF) * inverse + 127) / 255) & 0xFF;
    let blue = (((foreground & 0xFF) * base + (background & 0xFF) * inverse + 127) / 255) & 0xFF;
    (red << 16) | (green << 8) | blue
}

fn encode(screen: &Screen, rgb: u32) -> u32 {
    let red = ((rgb >> 16) & 0xFF) as u8;
    let green = ((rgb >> 8) & 0xFF) as u8;
    let blue = (rgb & 0xFF) as u8;
    match screen.format {
        0 => red as u32 | (green as u32) << 8 | (blue as u32) << 16,
        1 => blue as u32 | (green as u32) << 8 | (red as u32) << 16,
        2 => {
            mask_channel(screen.mask[0], red)
                | mask_channel(screen.mask[1], green)
                | mask_channel(screen.mask[2], blue)
        }
        _ => 0,
    }
}

fn mask_channel(mask: u32, value: u8) -> u32 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let max = if bits >= 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    let scaled = ((value as u64 * max as u64 + 127) / 255) as u32;
    (scaled << shift) & mask
}
