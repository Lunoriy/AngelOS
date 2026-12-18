//! ANGEL SPLASH — the first screen that belongs to AngelOS!.
//!
//! The loader paints the first frame and every later boot milestone repaints
//! one step of the progress line. The left third of the screen stays black and
//! carries the live boot log; the banner, progress line and status sit centred
//! in the right two thirds, as the ORBITAL specification describes. Text uses
//! the anti-aliased Aileron atlases shipped in `assets/font/`, so no font engine
//! is needed here and no allocation happens.
//!
//! Every entry point is best effort: an absent or unexpected framebuffer makes
//! the call return `false` without touching memory, so the boot continues as it
//! did before. Set [`ENABLED`] to `false` in this one line to switch the whole
//! splash off in both the loader and the kernel.

#![no_std]

use angel_bootinfo::Screen;

/// One-line switch for the boot splash in the loader and the kernel.
pub const ENABLED: bool = true;

/// The accent colour shared with the login screen and the terminal.
pub const ACCENT: u32 = 0x00F2_F2F2;

/// Black background the splash paints over firmware output.
pub const BACKGROUND: u32 = 0x0000_0000;

const TITLE_COLOR: u32 = 0x00F2_F2F2;
const START_TEXT: u32 = 0x00B0_B0B0;
const LOG_TEXT: u32 = 0x00F2_F2F2;
const TRACK_COLOR: u32 = 0x0030_3030;

const TITLE: &[u8] = b"AngelOS!";
const STATUS: &[u8] = b"Starting ...";

static DISPLAY_DATA: &[u8] = include_bytes!("../../../assets/font/angel-display.fnt");
static DISPLAY_COMPACT_DATA: &[u8] = include_bytes!("../../../assets/font/angel-display-compact.fnt");
static MONO_DATA: &[u8] = include_bytes!("../../../assets/font/angel-mono.fnt");
static UI_DATA: &[u8] = include_bytes!("../../../assets/font/angel-ui.fnt");
const FONT_MAGIC: &[u8; 8] = b"ANGLADV1";
const FONT_HEADER: usize = 12;

const MIN_WIDTH: u32 = 320;
const MIN_HEIGHT: u32 = 200;

const LOG_MARGIN: i64 = 10;
const LOG_LINE_GAP: i64 = 4;
const LOG_MAX_LINES: usize = 32;
const LOG_LINE_BYTES: usize = 192;

/// The four boot milestones, in order. `None` is the first frame before the
/// loader has finished.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SplashStep {
    None = 0,
    LoaderDone = 1,
    MemoryMap = 2,
    Framebuffer = 3,
    StartingShell = 4,
}

impl SplashStep {
    pub const COUNT: usize = 4;

    fn reached(self) -> usize {
        (self as usize).min(Self::COUNT)
    }
}

/// True when the splash is allowed to paint at all.
pub const fn enabled() -> bool {
    ENABLED
}

/// True when the surface is a plain 32-bit direct framebuffer that fits the
/// complete stride. Anything unexpected disables the splash for this boot.
pub fn available(screen: &Screen) -> bool {
    if !screen.valid
        || screen.base == 0
        || screen.width < MIN_WIDTH
        || screen.height < MIN_HEIGHT
        || screen.stride < screen.width
        || screen.bytes == 0
    {
        return false;
    }
    if screen.format > 2 {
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

// ---------------------------------------------------------------------------
// High-resolution font atlas
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub struct Font {
    pub width: i64,
    pub height: i64,
    first: u8,
    count: u8,
    advances: &'static [u8],
    pixels: &'static [u8],
}

fn parse_font(data: &'static [u8]) -> Font {
    let empty = Font { width: 0, height: 0, first: 32, count: 0, advances: &[], pixels: &[] };
    if data.len() < FONT_HEADER || &data[..8] != FONT_MAGIC {
        return empty;
    }
    let width = data[8] as usize;
    let height = data[9] as usize;
    let first = data[10];
    let count = data[11] as usize;
    let table = FONT_HEADER + count;
    let cells = count * width * height;
    if width == 0 || height == 0 || count == 0 || data.len() < table + cells {
        return empty;
    }
    Font {
        width: width as i64,
        height: height as i64,
        first,
        count: count as u8,
        advances: &data[FONT_HEADER..table],
        pixels: &data[table..table + cells],
    }
}

/// Large proportional face for the banner and the menu title.
pub fn display_font() -> Font {
    parse_font(DISPLAY_DATA)
}

/// Smaller display face for low-resolution screens.
pub fn compact_display_font() -> Font {
    parse_font(DISPLAY_COMPACT_DATA)
}

/// Fixed-cell face for the boot log and status lines.
pub fn mono_font() -> Font {
    parse_font(MONO_DATA)
}

/// Proportional body face for menu entries.
pub fn ui_font() -> Font {
    parse_font(UI_DATA)
}

impl Font {
    fn advance(&self, byte: u8) -> i64 {
        if self.count == 0 || byte < self.first {
            return 0;
        }
        let index = (byte - self.first) as usize;
        if index >= self.count as usize {
            return 0;
        }
        let value = self.advances.get(index).copied().unwrap_or(self.width as u8);
        if value == 0 { self.width } else { value as i64 }
    }
}

/// Width of a byte string in pixels.
pub fn text_width(font: Font, text: &[u8]) -> i64 {
    text.iter().map(|byte| font.advance(*byte)).sum()
}

/// Draw a byte string on `screen`, clipped to the right and bottom edges.
/// The glyph coverage is blended over `background`, which must match the fill
/// already painted into that region.
pub fn draw_text(
    screen: &Screen,
    font: Font,
    text: &[u8],
    left: i64,
    top: i64,
    color: u32,
    background: u32,
    clip_right: i64,
    clip_bottom: i64,
) {
    if font.width == 0 || font.height == 0 {
        return;
    }
    let right = clip_right.min(screen.width as i64);
    let bottom = clip_bottom.min(screen.height as i64);
    let glyph_bytes = (font.width * font.height) as usize;
    let mut pen = left;
    for &byte in text {
        let advance = font.advance(byte);
        if pen >= right {
            break;
        }
        if byte >= font.first && byte < font.first.saturating_add(font.count) {
            let glyph = (byte - font.first) as usize;
            let origin_x = pen;
            let mut row = 0i64;
            while row < font.height {
                let y = top + row;
                if y >= 0 && y < bottom {
                    let mut x = 0i64;
                    while x < font.width {
                        let px = origin_x + x;
                        if px >= 0 && px < right {
                            let index = glyph * glyph_bytes + (row * font.width + x) as usize;
                            if let Some(&alpha) = font.pixels.get(index) {
                                if alpha != 0 {
                                    let blended = blend(background, color, alpha);
                                    write_pixel(screen, px as u32, y as u32, encode(screen, blended));
                                }
                            }
                        }
                        x += 1;
                    }
                }
                row += 1;
            }
        }
        pen += advance;
    }
}

// ---------------------------------------------------------------------------
// Framebuffer boot log, left third
// ---------------------------------------------------------------------------

struct Log {
    lines: [[u8; LOG_LINE_BYTES]; LOG_MAX_LINES],
    lengths: [u8; LOG_MAX_LINES],
    count: usize,
    current: [u8; LOG_LINE_BYTES],
    current_len: usize,
    screen: Screen,
    active: bool,
}

const fn empty_log() -> Log {
    Log {
        lines: [[0u8; LOG_LINE_BYTES]; LOG_MAX_LINES],
        lengths: [0u8; LOG_MAX_LINES],
        count: 0,
        current: [0u8; LOG_LINE_BYTES],
        current_len: 0,
        screen: Screen::EMPTY,
        active: false,
    }
}

static mut LOG: Log = empty_log();

fn log_columns(screen: &Screen) -> usize {
    let boundary = (screen.width / 3) as i64;
    let available = (boundary - 2 * LOG_MARGIN).max(0);
    let width = mono_font().width.max(1);
    ((available / width) as usize).clamp(8, LOG_LINE_BYTES)
}

fn log_line_height() -> i64 {
    mono_font().height + LOG_LINE_GAP
}

fn max_log_rows(screen: &Screen) -> usize {
    let height = screen.height as i64;
    let line = log_line_height().max(1);
    ((height - 2 * LOG_MARGIN).max(0) / line) as usize
}

fn push_log_chunk(log: &mut Log, chunk: &[u8]) {
    if log.count == LOG_MAX_LINES {
        for index in 1..LOG_MAX_LINES {
            log.lines[index - 1] = log.lines[index];
            log.lengths[index - 1] = log.lengths[index];
        }
        log.count -= 1;
    }
    let index = log.count;
    let len = chunk.len().min(LOG_LINE_BYTES);
    log.lines[index][..len].copy_from_slice(&chunk[..len]);
    log.lengths[index] = len as u8;
    log.count += 1;
}

fn commit_log_line(log: &mut Log, columns: usize) {
    if log.current_len == 0 {
        push_log_chunk(log, b"");
        return;
    }
    let mut start = 0usize;
    let mut chunk = [0u8; LOG_LINE_BYTES];
    let mut indent = 0usize;
    while indent < log.current_len && indent < columns / 3 && log.current[indent] == b' ' {
        indent += 1;
    }
    while start < log.current_len {
        let limit = (start + columns).min(log.current_len);
        let mut end = limit;
        if limit < log.current_len {
            // Break at the last space that fits so words stay whole.
            let mut index = limit;
            while index > start {
                if log.current[index - 1] == b' ' {
                    end = index - 1;
                    break;
                }
                index -= 1;
            }
            if end <= start + indent {
                end = limit;
            }
        }
        let padding = if start > 0 { indent } else { 0 };
        let len = (end - start).min(LOG_LINE_BYTES - padding);
        for slot in chunk[..padding].iter_mut() {
            *slot = b' ';
        }
        chunk[padding..padding + len].copy_from_slice(&log.current[start..start + len]);
        push_log_chunk(log, &chunk[..padding + len]);
        start += len;
        while start < log.current_len && log.current[start] == b' ' {
            start += 1;
        }
    }
    log.current_len = 0;
}

/// Append serial console text to the framebuffer boot log. The loader calls
/// this for every line it prints, so the left third mirrors the serial log.
pub fn log_str(text: &str) {
    // SAFETY: the boot path is single-threaded and this is the only writer.
    let log = unsafe { &mut *core::ptr::addr_of_mut!(LOG) };
    let columns = if log.active { log_columns(&log.screen) } else { 32 };
    let mut changed = false;
    for &byte in text.as_bytes() {
        if byte == b'\n' {
            commit_log_line(log, columns);
            if log.count > LOG_MAX_LINES { log.count = LOG_MAX_LINES; }
            changed = true;
        } else if byte != b'\r' {
            if log.current_len >= LOG_LINE_BYTES {
                commit_log_line(log, columns);
                changed = true;
            }
            log.current[log.current_len] = byte;
            log.current_len += 1;
        }
    }
    if changed && log.active {
        redraw_log(log);
    }
}

fn redraw_log(log: &mut Log) {
    if !log.active {
        return;
    }
    let screen = log.screen;
    let boundary = (screen.width / 3) as i64;
    fill_rect(&screen, 0, 0, boundary, screen.height as i64, BACKGROUND);
    let rows = max_log_rows(&screen);
    let first = log.count.saturating_sub(rows);
    let font = mono_font();
    let line_height = log_line_height();
    let mut row = 0usize;
    let mut index = first;
    while index < log.count {
        let len = log.lengths[index] as usize;
        let y = LOG_MARGIN + row as i64 * line_height;
        draw_text(
            &screen,
            font,
            &log.lines[index][..len],
            LOG_MARGIN,
            y,
            LOG_TEXT,
            BACKGROUND,
            boundary - 6,
            screen.height as i64 - 4,
        );
        row += 1;
        index += 1;
    }
}

/// Redraw the stored boot log into the left third of `screen`. The boot menu
/// calls this after it has painted the right side.
pub fn draw_log_panel(screen: &Screen) -> bool {
    if !available(screen) {
        return false;
    }
    // SAFETY: boot-time single writer.
    let log = unsafe { &mut *core::ptr::addr_of_mut!(LOG) };
    log.screen = *screen;
    log.active = true;
    redraw_log(log);
    true
}

// ---------------------------------------------------------------------------
// Splash frame
// ---------------------------------------------------------------------------

/// Paint the complete first frame with `step` milestones lit. This clears the
/// firmware text and is the only full paint before the final clear.
pub fn paint(screen: &Screen, step: SplashStep) -> bool {
    if !ENABLED || !available(screen) {
        return false;
    }
    let display = display_for(screen);
    let mono = mono_font();
    if display.width == 0 || mono.width == 0 {
        return false;
    }
    fill_screen(screen, BACKGROUND);
    // SAFETY: boot-time single writer.
    unsafe {
        let log = &mut *core::ptr::addr_of_mut!(LOG);
        if !log.active {
            log.screen = *screen;
            log.active = true;
        }
    }
    paint_artwork(screen, display, mono, step);
    draw_log_panel(screen);
    true
}

fn display_for(screen: &Screen) -> Font {
    let h = screen.height as i64;
    if h < 700 {
        let compact = compact_display_font();
        if compact.width > 0 {
            return compact;
        }
    }
    display_font()
}

fn paint_artwork(screen: &Screen, display: Font, mono: Font, step: SplashStep) {
    let w = screen.width as i64;
    let h = screen.height as i64;
    let left = (screen.width / 3) as i64;
    let centre_x = left + (w - left) / 2;
    let compact = h < 700;

    let title_width = text_width(display, TITLE);
    let title_height = display.height;
    let mark_radius: i64 = if compact { 8 } else if h >= 900 { 14 } else { 11 };
    let gap_mark: i64 = if compact { 10 } else if h >= 900 { 18 } else { 14 };
    let gap_line: i64 = if compact { 12 } else if h >= 900 { 22 } else { 16 };
    let line_height: i64 = if compact { 3 } else { 4 };
    let gap_status: i64 = if compact { 10 } else if h >= 900 { 18 } else { 12 };
    let status_height = mono.height;
    let total = mark_radius * 2 + gap_mark + title_height + gap_line + line_height + gap_status + status_height;
    let top = ((h - total) / 2).max(8);
    let mark_cy = top + mark_radius;
    let title_top = top + mark_radius * 2 + gap_mark;
    let line_top = title_top + title_height + gap_line;
    let status_top = line_top + line_height + gap_status;

    // The diamond mark sits above the wordmark, both centred in the right region.
    fill_diamond(screen, centre_x, mark_cy, mark_radius, ACCENT);
    fill_diamond(screen, centre_x, mark_cy, mark_radius * 54 / 100, BACKGROUND);
    fill_diamond(screen, centre_x, mark_cy, mark_radius * 22 / 100, ACCENT);

    let title_left = (centre_x - title_width / 2).max(left + 8);
    draw_text(
        screen,
        display,
        TITLE,
        title_left,
        title_top,
        TITLE_COLOR,
        BACKGROUND,
        w - 8,
        line_top,
    );

    let line_width: i64 = if w >= 1600 { 320 } else if w >= 1152 { 264 } else { 208 };
    let line_left = centre_x - line_width / 2;
    let segment_gap: i64 = 8;
    let segment = (line_width - segment_gap * (SplashStep::COUNT as i64 - 1)) / SplashStep::COUNT as i64;
    let reached = step.reached() as i64;
    let mut index = 0i64;
    while index < SplashStep::COUNT as i64 {
        let x = line_left + index * (segment + segment_gap);
        let color = if index < reached { ACCENT } else { TRACK_COLOR };
        fill_rect(screen, x, line_top, segment, line_height, color);
        index += 1;
    }

    let status_width = text_width(mono, STATUS);
    let status_left = centre_x - status_width / 2;
    draw_text(
        screen,
        mono,
        STATUS,
        status_left,
        status_top,
        START_TEXT,
        BACKGROUND,
        w - 8,
        h,
    );
}

/// Redraw only the step line with milestones up to `step` lit. The first frame
/// must already be on screen; this is the one repaint a milestone costs.
pub fn mark(screen: &Screen, step: SplashStep) -> bool {
    if !ENABLED || !available(screen) {
        return false;
    }
    let display = display_for(screen);
    let mono = mono_font();
    if display.width == 0 || mono.width == 0 {
        return false;
    }
    paint_artwork(screen, display, mono, step);
    true
}

/// Clear the complete framebuffer, padding pixels included. Called after the
/// last step so no splash pixel remains behind the normal boot console.
pub fn clear(screen: &Screen) -> bool {
    if !available(screen) {
        return false;
    }
    fill_screen(screen, 0);
    true
}

// ---------------------------------------------------------------------------
// Pixel helpers
// ---------------------------------------------------------------------------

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
