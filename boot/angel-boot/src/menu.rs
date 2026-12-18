//! Boot menu renderer and configuration parser.
//!
//! The screen is split like the boot splash: the left third carries the live
//! loader log on black, the right two thirds carry the banner, the three boot
//! entries and the countdown. Text uses the anti-aliased Aileron atlases from
//! `assets/font/` at their native size, so nothing is scaled block by block.
//! Every entry point returns `false` or `None` on a bad surface or malformed
//! font, so the loader can fall back to the normal start with no delay.

use angel_bootinfo::Screen;
use angel_splash::{self, Font};

pub const BACKGROUND: u32 = 0x0000_0000;
pub const ACCENT: u32 = 0x00F2_F2F2;
const TITLE_COLOR: u32 = 0x00F2_F2F2;
const ROW_TEXT: u32 = 0x00B0_B0B0;
const MUTED: u32 = 0x0073_7373;
const ROW_SELECTED: u32 = 0x0038_3838;
const ROW_CARD: u32 = 0x0010_1010;
const ROW_BORDER: u32 = 0x0030_3030;
const TRACK: u32 = 0x0030_3030;

const TITLE: &[u8] = b"AngelOS!";
const SUBTITLE: &[u8] = b"Boot menu";
const HINT: &[u8] = b"Arrow keys and Enter, or number keys 1-3";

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

    pub fn description(self) -> &'static str {
        match self {
            BootMode::Normal => "Full splash and desktop",
            BootMode::NoSplash => "Skip the boot animation",
            BootMode::Serial => "Serial console on COM1",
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

struct Layout {
    right: i64,
    centre_x: i64,
    title_top: i64,
    subtitle_top: i64,
    rows_top: i64,
    row_left: i64,
    row_width: i64,
    row_height: i64,
    row_gap: i64,
    hint_top: i64,
    count_top: i64,
    bar_top: i64,
    bar_left: i64,
    bar_segment: i64,
    bar_gap: i64,
    bar_height: i64,
    bottom: i64,
    show_hint: bool,
}

fn display_for(screen: &Screen) -> Font {
    let compact = screen.height < 600 || screen.width < 900;
    if compact {
        let font = angel_splash::compact_display_font();
        if font.width > 0 {
            return font;
        }
    }
    angel_splash::display_font()
}

fn layout(screen: &Screen, display: Font, ui: Font) -> Layout {
    let w = screen.width as i64;
    let h = screen.height as i64;
    let left = (screen.width / 3) as i64;
    let right = w;
    let centre_x = left + (w - left) / 2;
    let compact = h < 600 || w < 900;
    let header_gap = if compact { 12 } else { 30 };
    let row_width = ((right - left) * 76 / 100).clamp(300, 560);
    let row_left = centre_x - row_width / 2;
    let row_height = if compact { 48 } else { 64 };
    let row_gap = if compact { 8 } else { 14 };
    let rows_height = MODE_COUNT as i64 * row_height + (MODE_COUNT as i64 - 1) * row_gap;
    let hint_gap = if compact { 8 } else { 24 };
    let count_gap = if compact { 6 } else { 16 };
    let bar_gap_below = if compact { 6 } else { 10 };
    let bar_height = if compact { 3 } else { 4 };
    let bar_segment = if compact { 30 } else { 44 };
    let bar_gap = if compact { 5 } else { 8 };

    let base = display.height + 2 + ui.height + header_gap + rows_height;
    let with_hint = base + hint_gap + ui.height + count_gap + ui.height + bar_gap_below + bar_height;
    let without_hint = base + count_gap + ui.height + bar_gap_below + bar_height;
    let margin = if compact { 4 } else { (h * 4 / 100).max(16) };
    let show_hint = with_hint + 2 * margin <= h;
    let total = if show_hint { with_hint } else { without_hint };
    let title_top = ((h - total) / 2).max(if compact { 4 } else { 12 });
    let subtitle_top = title_top + display.height + 2;
    let rows_top = subtitle_top + ui.height + header_gap;
    let rows_bottom = rows_top + rows_height;
    let hint_top = if show_hint { rows_bottom + hint_gap } else { 0 };
    let count_top = if show_hint { hint_top + ui.height + count_gap } else { rows_bottom + count_gap };
    let bar_top = count_top + ui.height + bar_gap_below;
    let bar_width = COUNTDOWN_SECONDS as i64 * bar_segment + (COUNTDOWN_SECONDS as i64 - 1) * bar_gap;
    Layout {
        right,
        centre_x,
        title_top,
        subtitle_top,
        rows_top,
        row_left,
        row_width,
        row_height,
        row_gap,
        hint_top,
        count_top,
        bar_top,
        bar_left: centre_x - bar_width / 2,
        bar_segment,
        bar_gap,
        bar_height,
        bottom: h,
        show_hint,
    }
}

/// Paint the complete menu. Returns `false` when the surface or font is not
/// usable, without writing any pixel.
pub fn draw(screen: &Screen, selected: usize, remaining_secs: u32, stopped: bool) -> bool {
    if !available(screen) {
        return false;
    }
    let display = display_for(screen);
    let ui = angel_splash::ui_font();
    let mono = angel_splash::mono_font();
    if display.width == 0 || ui.width == 0 || mono.width == 0 {
        return false;
    }
    let layout = layout(screen, display, ui);
    fill_screen(screen, BACKGROUND);
    // Left third: live loader log.
    let _ = angel_splash::draw_log_panel(screen);
    // Right region background stays black; banner and entries are drawn on top.
    let title_width = angel_splash::text_width(display, TITLE);
    angel_splash::draw_text(
        screen,
        display,
        TITLE,
        layout.centre_x - title_width / 2,
        layout.title_top,
        TITLE_COLOR,
        BACKGROUND,
        layout.right - 8,
        layout.bottom,
    );
    let subtitle_width = angel_splash::text_width(ui, SUBTITLE);
    angel_splash::draw_text(
        screen,
        ui,
        SUBTITLE,
        layout.centre_x - subtitle_width / 2,
        layout.subtitle_top,
        MUTED,
        BACKGROUND,
        layout.right - 8,
        layout.bottom,
    );

    let mut index = 0usize;
    while index < MODE_COUNT {
        let top = layout.rows_top + index as i64 * (layout.row_height + layout.row_gap);
        let is_selected = index == selected;
        let fill = if is_selected { ROW_SELECTED } else { ROW_CARD };
        let border = if is_selected { ACCENT } else { ROW_BORDER };
        paint_round_card(screen, layout.row_left, top, layout.row_width, layout.row_height, 10, fill, border);
        if is_selected {
            let bar_width = 4;
            fill_rect(screen, layout.row_left, top + 10, bar_width, layout.row_height - 20, ACCENT);
        }
        let mode = BootMode::from_index(index);
        if let Some(mode) = mode {
            let text_color = if is_selected { ACCENT } else { ROW_TEXT };
            let text_left = layout.row_left + 24;
            let title_top = top + (layout.row_height - (ui.height + ui.height - 2)) / 2;
            let clip_right = layout.row_left + layout.row_width - 50;
            angel_splash::draw_text(
                screen,
                ui,
                mode.title().as_bytes(),
                text_left,
                title_top,
                text_color,
                fill,
                clip_right,
                top + layout.row_height,
            );
            angel_splash::draw_text(
                screen,
                ui,
                mode.description().as_bytes(),
                text_left,
                title_top + ui.height - 2,
                if is_selected { ROW_TEXT } else { MUTED },
                fill,
                clip_right,
                top + layout.row_height,
            );
            let number = [b'1' + index as u8];
            let number_width = angel_splash::text_width(ui, &number);
            angel_splash::draw_text(
                screen,
                ui,
                &number,
                layout.row_left + layout.row_width - 20 - number_width,
                top + (layout.row_height - ui.height) / 2,
                text_color,
                fill,
                layout.row_left + layout.row_width - 8,
                top + layout.row_height,
            );
        }
        index += 1;
    }

    if layout.show_hint {
        let hint_width = angel_splash::text_width(ui, HINT);
        angel_splash::draw_text(
            screen,
            ui,
            HINT,
            layout.centre_x - hint_width / 2,
            layout.hint_top,
            MUTED,
            BACKGROUND,
            layout.right - 8,
            layout.bottom,
        );
    }
    paint_countdown(screen, &layout, ui, remaining_secs, stopped);
    true
}

/// Repaint only the countdown strip; used for each one-second tick.
pub fn draw_countdown(screen: &Screen, remaining_secs: u32, stopped: bool) -> bool {
    if !available(screen) {
        return false;
    }
    let display = display_for(screen);
    let ui = angel_splash::ui_font();
    if display.width == 0 || ui.width == 0 {
        return false;
    }
    let layout = layout(screen, display, ui);
    paint_countdown(screen, &layout, ui, remaining_secs, stopped);
    true
}

fn paint_countdown(
    screen: &Screen,
    layout: &Layout,
    ui: Font,
    remaining_secs: u32,
    stopped: bool,
) {
    let right = layout.right;
    let strip_top = layout.count_top - 6;
    fill_rect(screen, (screen.width / 3) as i64, strip_top, right - (screen.width / 3) as i64,
        screen.height as i64 - strip_top, BACKGROUND);
    let count_text: &[u8];
    let mut text = [0u8; 24];
    if stopped {
        count_text = b"Countdown stopped";
    } else {
        let value = remaining_secs.min(COUNTDOWN_SECONDS).max(1);
        text[..12].copy_from_slice(b"Starting in ");
        text[12] = b'0' + value as u8;
        text[13] = b' ';
        text[14] = b's';
        count_text = &text[..15];
    }
    let width = angel_splash::text_width(ui, count_text);
    angel_splash::draw_text(
        screen,
        ui,
        count_text,
        layout.centre_x - width / 2,
        layout.count_top,
        ACCENT,
        BACKGROUND,
        right - 8,
        layout.bottom,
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

fn paint_round_card(
    screen: &Screen,
    left: i64,
    top: i64,
    width: i64,
    height: i64,
    radius: i64,
    fill: u32,
    border: u32,
) {
    if width <= 0 || height <= 0 {
        return;
    }
    let radius = radius.min(width / 2).min(height / 2);
    let raw_fill = encode(screen, fill);
    let raw_border = encode(screen, border);
    let mut dy = 0i64;
    while dy < height {
        let inset = corner_inset(dy, height, radius);
        let start = left + inset;
        let end = left + width - inset;
        let edge = dy == 0 || dy == height - 1 || inset != corner_inset(dy - 1, height, radius)
            || inset != corner_inset(dy + 1, height, radius);
        let mut x = start;
        while x < end {
            if x >= 0 && x < screen.width as i64 {
                let pixel = if edge && (x == start || x == end - 1) { raw_border } else { raw_fill };
                write_pixel(screen, x as u32, (top + dy) as u32, pixel);
            }
            x += 1;
        }
        dy += 1;
    }
}

/// Horizontal inset of a rounded corner at row `y`, using a quarter-circle
/// approximation with a final 1 px step for the anti-aliased look.
fn corner_inset(y: i64, height: i64, radius: i64) -> i64 {
    if radius <= 0 {
        return 0;
    }
    let from_edge = if y < radius {
        radius - y
    } else if y >= height - radius {
        y - (height - radius) + 1
    } else {
        return 0;
    };
    let value = radius * radius - from_edge * from_edge;
    if value <= 0 {
        return radius;
    }
    // Integer square root of value, subtract from radius for the inset.
    let mut root = 0i64;
    while (root + 1) * (root + 1) <= value {
        root += 1;
    }
    radius - root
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
