//! ANGEL BROWSER RENDER — window geometry and glyph lookup, no pixel writes.
//!
//! The compositor branch (`feat/compositor`) is not merged into `main`, so this
//! stage paints one window straight into the GPU framebuffer: a titled
//! rectangle with an address row, a status row and a block of text lines. The
//! geometry lives here because it is pure arithmetic and can be tested on the
//! host; `mod.rs` owns the volatile stores.
//!
//! The glyphs are the font the boot splash already carries,
//! `assets/font/angel-13x15.fnt`: one alpha byte per pixel, printable ASCII from
//! `' '`. No second font, no font engine, no scaling.

/// The font the splash console uses. Reused, not copied.
pub static FONT: &[u8] = include_bytes!("../../../assets/font/angel-13x15.fnt");
const FONT_MAGIC: &[u8; 8] = b"ANGLFONT";
const FONT_HEADER: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub fn right(&self) -> u32 {
        self.x.saturating_add(self.width)
    }

    pub fn bottom(&self) -> u32 {
        self.y.saturating_add(self.height)
    }

    pub fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
}

/// Everything the painter needs about one window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layout {
    pub window: Rect,
    pub title: Rect,
    pub address: Rect,
    pub status: Rect,
    pub content: Rect,
    pub cell_width: u32,
    pub cell_height: u32,
    pub columns: usize,
    pub rows: usize,
}

/// Rows of chrome: title, address, status, plus the border margin.
const MARGIN: u32 = 8;

/// The window covers most of the screen and stays centred, so a shell prompt or
/// a boot line at the edges is not hidden for no reason.
pub fn window_rect(screen_width: u32, screen_height: u32) -> Rect {
    let width = screen_width.saturating_mul(19) / 20;
    let height = screen_height.saturating_mul(17) / 20;
    Rect {
        x: screen_width.saturating_sub(width) / 2,
        y: screen_height.saturating_sub(height) / 2,
        width,
        height,
    }
}

pub fn glyph_size() -> (u32, u32) {
    if FONT.len() < FONT_HEADER || &FONT[..8] != FONT_MAGIC {
        return (0, 0);
    }
    (FONT[8] as u32, FONT[9] as u32)
}

fn font_first() -> u16 {
    if FONT.len() < FONT_HEADER {
        return 0;
    }
    FONT[10] as u16
}

fn font_count() -> u16 {
    if FONT.len() < FONT_HEADER {
        return 0;
    }
    FONT[11] as u16
}

/// Alpha coverage for one character: one byte per pixel, row-major.
pub fn glyph(character: char) -> Option<&'static [u8]> {
    let (width, height) = glyph_size();
    if width == 0 || height == 0 {
        return None;
    }
    let mut code = character as u32;
    if character == '\t' || character == '\r' {
        code = b' ' as u32;
    }
    if code < font_first() as u32 || code >= font_first() as u32 + font_count() as u32 {
        code = b'?' as u32;
        if code < font_first() as u32 || code >= font_first() as u32 + font_count() as u32 {
            return None;
        }
    }
    let cell = (width * height) as usize;
    let start = FONT_HEADER + (code - font_first() as u32) as usize * cell;
    let end = start + cell;
    if end > FONT.len() {
        return None;
    }
    Some(&FONT[start..end])
}

/// Width in pixels of a text run at the fixed cell size.
pub fn text_width(text: &str) -> u32 {
    let (width, _) = glyph_size();
    width.saturating_mul(text.chars().count() as u32)
}

/// Cut a line down to `columns`. The tail is kept, because the interesting part
/// of an address being typed is its end.
pub fn fit_tail(text: &str, columns: usize) -> alloc::string::String {
    let count = text.chars().count();
    if columns == 0 {
        return alloc::string::String::new();
    }
    if count <= columns {
        return alloc::string::String::from(text);
    }
    let skip = count - (columns - 1);
    let mut out = alloc::string::String::from("<");
    out.extend(text.chars().skip(skip).take(columns - 1));
    out
}

/// Cut a line down to `columns` from the start, with a trailing `>` when it was
/// shortened. Used for the title and the status lines.
pub fn fit_head(text: &str, columns: usize) -> alloc::string::String {
    let count = text.chars().count();
    if columns == 0 {
        return alloc::string::String::new();
    }
    if count <= columns {
        return alloc::string::String::from(text);
    }
    let mut out = alloc::string::String::new();
    out.extend(text.chars().take(columns - 1));
    out.push('>');
    out
}

/// Lay the whole window out for one screen. Returns `None` when the screen is
/// too small for a title row, an address row and one line of content.
pub fn layout(screen_width: u32, screen_height: u32) -> Option<Layout> {
    let (cell_width, cell_height) = glyph_size();
    if cell_width == 0 || cell_height == 0 {
        return None;
    }
    let window = window_rect(screen_width, screen_height);
    if window.width <= MARGIN * 2 + cell_width || window.height <= MARGIN * 2 + cell_height * 3 {
        return None;
    }
    let inner_width = window.width - MARGIN * 2;
    let inner_left = window.x + MARGIN;
    let title = Rect {
        x: inner_left,
        y: window.y + MARGIN,
        width: inner_width,
        height: cell_height,
    };
    let address = Rect {
        x: inner_left,
        y: title.bottom() + 6,
        width: inner_width,
        height: cell_height + 8,
    };
    let status = Rect {
        x: inner_left,
        y: address.bottom() + 6,
        width: inner_width,
        height: cell_height,
    };
    let content_top = status.bottom() + 6;
    let content_height = window
        .bottom()
        .saturating_sub(MARGIN)
        .saturating_sub(content_top);
    if content_height < cell_height {
        return None;
    }
    let content = Rect {
        x: inner_left,
        y: content_top,
        width: inner_width,
        height: content_height,
    };
    Some(Layout {
        window,
        title,
        address,
        status,
        content,
        cell_width,
        cell_height,
        columns: (inner_width / cell_width) as usize,
        rows: (content_height / cell_height) as usize,
    })
}

/// Palette. One place, so the window looks the same in every state.
pub const BACKGROUND: u32 = 0x0000_0000;
pub const WINDOW_FILL: u32 = 0x0014_1618;
pub const WINDOW_BORDER: u32 = 0x0030_3538;
pub const TITLE_FILL: u32 = 0x0020_2426;
pub const TITLE_TEXT: u32 = 0x00E8_E8E8;
pub const ADDRESS_FILL: u32 = 0x0008_0A0C;
pub const ADDRESS_TEXT: u32 = 0x00F8_F8F8;
pub const STATUS_TEXT: u32 = 0x0090_989C;
pub const BODY_TEXT: u32 = 0x00D0_D4D8;
pub const CURSOR: u32 = 0x00F0_C040;
pub const ERROR_TEXT: u32 = 0x00F0_7060;
