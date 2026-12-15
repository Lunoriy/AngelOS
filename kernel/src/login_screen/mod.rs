//! ANGEL LOGIN SCREEN — the card, the fields and the rules behind them.
//!
//! This module is the part of the login screen that can be reasoned about
//! without a framebuffer: the palette, the layout numbers, the form state, the
//! error line and the decision to draw a card or to fall back to the text
//! prompt. The drawing itself lives in `paint.rs`, which needs the compositor,
//! the framebuffer and the font.
//!
//! The screen is the same window language as the terminal widget: a rounded
//! card over the blurred wallpaper of the moment, a 13x15 font, and the accent
//! colour the terminal already uses. The design brief is [`palette`] and the
//! numbers in [`layout`]; `docs/LOGIN.md` says where they come from and what
//! still needs a real screen.

use alloc::format;
use alloc::string::String;

use crate::gfx::Rect;
use crate::login::{self, Auth};

/// The drawing half: surfaces, font, input loop. Not part of the host build.
#[cfg(any(target_os = "none", target_os = "uefi"))]
pub mod paint;

/// Every colour and every design number, in one place.
///
/// The brief lists these values; do not scatter them into the drawing code.
pub mod palette {
    /// The accent the terminal widget uses for the cursor and the selection.
    pub const ACCENT: u32 = 0x00FF_C14D;
    /// Card body, drawn at [`CARD_ALPHA`] over the blurred wallpaper.
    pub const CARD_BODY: u32 = 0x0010_1418;
    /// Alpha of the card body, 24 of 255.
    pub const CARD_ALPHA: u8 = 24;
    /// Normal text on the card.
    pub const TEXT: u32 = 0x00F2_F4F7;
    /// Labels, subtitle, footer and the console hint.
    pub const MUTED: u32 = 0x008A_929C;
    /// The error line.
    pub const ERROR: u32 = 0x00FF_6B6B;
    /// The flat background used when no wallpaper can be sampled.
    pub const FLAT_BACKGROUND: u32 = 0xFF10_1418;
    /// Behind the card the wallpaper is darkened by this many percent.
    pub const DARKEN_PERCENT: u8 = 40;
    /// Box blur radius of the wallpaper, in pixels.
    pub const BLUR_RADIUS: usize = 12;
    /// Fade out after a successful login, in milliseconds.
    pub const FADE_MS: u64 = 200;
    /// One pulse of the active underline while the password is checked.
    pub const PULSE_MS: u64 = 700;
    /// Lowest and highest underline alpha of that pulse.
    pub const PULSE_LOW: u8 = 96;
    pub const PULSE_HIGH: u8 = 255;

    // Design geometry at 1024x768. [`super::layout`] scales these numbers.
    pub const BASE_WIDTH: i32 = 1024;
    pub const BASE_HEIGHT: i32 = 768;
    pub const CARD_WIDTH: i32 = 420;
    pub const CARD_MIN_HEIGHT: i32 = 260;
    pub const CARD_RADIUS: i32 = 14;
    pub const CARD_BORDER: i32 = 2;
    pub const LOGO: i32 = 96;
    pub const LOGO_TOP: i32 = 24;
    pub const CONTENT_MARGIN: i32 = 28;
    pub const UNDERLINE: i32 = 1;
    pub const DOT_SPACING: i32 = 10;
    pub const DOT_RADIUS: i32 = 3;
    /// Smallest screen the card is drawn on; below this the text prompt is used.
    pub const MIN_WIDTH: i32 = 640;
    pub const MIN_HEIGHT: i32 = 480;
    /// Empty margin the card keeps from the screen edge.
    pub const SCREEN_MARGIN: i32 = 24;
}

/// The card body colour with its alpha in place.
pub const CARD_COLOR: u32 = ((palette::CARD_ALPHA as u32) << 24) | palette::CARD_BODY;

/// Cell of the font the card is drawn with, in pixels.
pub const GLYPH_WIDTH: i32 = 13;
pub const GLYPH_HEIGHT: i32 = 15;
/// One pixel between two glyph cells.
pub const GLYPH_GAP: i32 = 1;

/// Title, labels and hints, so no string lives in the drawing code.
pub const TITLE: &str = "AngelOS";
pub const LABEL_USER: &str = "user";
pub const LABEL_PASSWORD: &str = "password";
pub const FOOTER: &str = "Enter to sign in";
pub const CONSOLE_HINT: &str = "Ctrl+Alt+F2 console";
/// One line for every refusal. It never names the account or the reason.
pub const WRONG: &str = "wrong user or password";

/// Width of `text` when drawn at `scale`, without a trailing gap.
pub fn text_width(text: &str, scale: i32) -> i32 {
    let cell = (GLYPH_WIDTH + GLYPH_GAP) * scale.max(1);
    let width = text.chars().count() as i32 * cell - GLYPH_GAP * scale.max(1);
    width.max(0)
}

/// x of a text block of `width` centred in `inner_x..inner_x + inner_width`.
pub fn centre_x(inner_x: i32, inner_width: i32, width: i32) -> i32 {
    inner_x + (inner_width - width) / 2
}

/// The subtitle under the title: `version <version>`.
pub fn subtitle(version: &str) -> String {
    format!("version {version}")
}

/// Which field has the input focus.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Field {
    User,
    Password,
}

impl Field {
    /// The field Tab moves to.
    pub fn next(self) -> Field {
        match self {
            Field::User => Field::Password,
            Field::Password => Field::User,
        }
    }
}

/// One key from the input path. The kernel hands over bytes; a host test hands
/// over characters, so the form never looks at a keyboard.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Character(u8),
    Backspace,
    Tab,
    Enter,
    /// Esc: leave the card and use the text prompt.
    Console,
    /// Anything the screen has no use for, including control bytes.
    Ignore,
}

/// Map one raw byte from [`crate::input`] to a key.
pub fn key_from_byte(byte: u8) -> Key {
    match byte {
        b'\r' | b'\n' => Key::Enter,
        b'\t' => Key::Tab,
        0x7F | 0x08 => Key::Backspace,
        // Esc and Ctrl-C both leave the card: on the serial line there is no
        // modifier state, and a boot screen must always have a way out.
        0x1B | 0x03 => Key::Console,
        0x20..=0x7E => Key::Character(byte),
        _ => Key::Ignore,
    }
}

/// What the caller has to do after [`Form::handle`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Event {
    /// Nothing changed; the screen does not have to redraw.
    None,
    /// The form changed and the screen has to be painted again.
    Redraw,
    /// Sign in with [`Form::credentials`].
    Submit,
    /// Leave the card and run the text prompt.
    Console,
}

/// The two fields, the focus and the two rules that keep the password off the
/// glass: it is never rendered, and it never leaves this struct as text except
/// through [`Form::credentials`], which the caller hands straight to the check.
pub struct Form {
    user: String,
    password: String,
    focus: Field,
    /// False while a lockout runs: keys are ignored, Esc still works.
    enabled: bool,
}

impl Form {
    pub fn new() -> Self {
        Self {
            user: String::new(),
            password: String::new(),
            focus: Field::User,
            enabled: true,
        }
    }

    pub fn focus(&self) -> Field {
        self.focus
    }

    pub fn user(&self) -> &str {
        &self.user
    }

    /// How many dots the password field shows. That is the only thing about the
    /// password the screen ever draws.
    pub fn dots(&self) -> usize {
        self.password.len()
    }

    pub fn password_empty(&self) -> bool {
        self.password.is_empty()
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Disable or enable the fields. The lockout disables them.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// Put the focus back on the password field, which is where a retry starts.
    pub fn focus_password(&mut self) {
        self.focus = Field::Password;
    }

    /// Drop the password, keep the user name.
    pub fn clear_password(&mut self) {
        self.password.clear();
    }

    /// The typed pair, for the password check.
    pub fn credentials(&self) -> (&str, &str) {
        (self.user.trim(), &self.password)
    }

    /// Apply one key and report what the caller should do next.
    pub fn handle(&mut self, key: Key) -> Event {
        match key {
            // Esc leaves the card even while a lockout runs, so a broken screen
            // or a wrong clock never traps the operator at the boot.
            Key::Console => Event::Console,
            Key::Ignore => Event::None,
            _ if !self.enabled => Event::None,
            Key::Tab => {
                self.focus = self.focus.next();
                Event::Redraw
            }
            // Enter signs in from either field; which field has focus does not
            // change the meaning of the key.
            Key::Enter => Event::Submit,
            Key::Backspace => {
                let target = self.active_mut();
                if target.pop().is_some() {
                    Event::Redraw
                } else {
                    Event::None
                }
            }
            Key::Character(byte) => {
                let limit = match self.focus {
                    Field::User => login::NAME_MAX,
                    Field::Password => login::PASSWORD_MAX,
                };
                let target = self.active_mut();
                if target.len() < limit {
                    target.push(byte as char);
                    Event::Redraw
                } else {
                    Event::None
                }
            }
        }
    }

    fn active_mut(&mut self) -> &mut String {
        match self.focus {
            Field::User => &mut self.user,
            Field::Password => &mut self.password,
        }
    }
}

impl Default for Form {
    fn default() -> Self {
        Self::new()
    }
}

/// The one line under the fields.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorLine {
    /// Nothing to say: the line is empty and keeps its space.
    None,
    /// A refusal. The wording never says which part was wrong.
    Wrong,
    /// The account is closed; the line counts the seconds down.
    Wait(u64),
    /// A password is being checked; the underline pulses and the line is empty.
    Checking,
}

impl ErrorLine {
    /// The line for a finished check.
    pub fn from_auth(auth: Auth) -> ErrorLine {
        match auth {
            Auth::Ok => ErrorLine::None,
            Auth::LockedOut { wait_secs } => ErrorLine::Wait(wait_secs),
            _ => ErrorLine::Wrong,
        }
    }

    /// The text of the line, empty when there is nothing to say.
    pub fn text(self) -> String {
        match self {
            ErrorLine::None | ErrorLine::Checking => String::new(),
            ErrorLine::Wrong => String::from(WRONG),
            ErrorLine::Wait(seconds) => format!("locked, {seconds} s"),
        }
    }

    /// True while the fields stay disabled.
    pub fn blocks(self) -> bool {
        matches!(self, ErrorLine::Wait(_))
    }
}

/// Why the card is not drawn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reason {
    NoCompositor,
    NoFramebuffer,
    ScreenTooSmall,
    SurfaceRefused,
    /// The root account has no password yet; the text prompt owns the first
    /// boot setup screen, so the card is not drawn for it.
    SetupPending,
}

/// What the boot should do with the login.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Decision {
    Card,
    Text(Reason),
}

/// What the screen can see of the machine.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Env {
    pub compositor: bool,
    pub framebuffer: bool,
    pub width: i32,
    pub height: i32,
}

/// The fallback decision: a card only when a compositor with a framebuffer can
/// hold it. Every other answer ends in the text prompt, which is why a missing
/// device can slow the boot but never stop it.
pub fn decide(env: Env, setup_pending: bool) -> Decision {
    if setup_pending {
        return Decision::Text(Reason::SetupPending);
    }
    if !env.compositor {
        return Decision::Text(Reason::NoCompositor);
    }
    if !env.framebuffer {
        return Decision::Text(Reason::NoFramebuffer);
    }
    if env.width < palette::MIN_WIDTH || env.height < palette::MIN_HEIGHT {
        return Decision::Text(Reason::ScreenTooSmall);
    }
    let layout = layout(env.width, env.height);
    if layout.card.width + 2 * palette::SCREEN_MARGIN > env.width
        || layout.card.height + 2 * palette::SCREEN_MARGIN > env.height
    {
        return Decision::Text(Reason::ScreenTooSmall);
    }
    Decision::Card
}

/// Every rectangle and every baseline of the card.
///
/// `card` and `hint` are in screen space; everything else is card-local, so the
/// drawing code never has to add an offset twice.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layout {
    /// Scale of the design numbers, in percent of 1024x768.
    pub scale: i32,
    pub card: Rect,
    pub radius: i32,
    pub border: i32,
    pub logo: Rect,
    pub title_y: i32,
    pub subtitle_y: i32,
    pub user_label_y: i32,
    pub user_value_y: i32,
    pub user_line: Rect,
    pub password_label_y: i32,
    pub password_value_y: i32,
    pub password_line: Rect,
    pub error_y: i32,
    pub footer_y: i32,
    /// Baseline of the console hint at the bottom of the screen.
    pub hint_y: i32,
    /// Where a text block of that width starts, inside the card.
    pub centre: i32,
}

/// Scale one design number to the screen.
pub fn scaled_by(value: i32, scale: i32) -> i32 {
    (value * scale + 50) / 100
}

/// Compute the layout for a screen.
///
/// The card keeps the design width of 420 px and grows in height only when the
/// stack of logo, title, two fields, error line and footer needs more than the
/// design height of 260 px. At 1024x768 it does: the brief's numbers add up to
/// more than 260 px, and a card that clips its own footer is not finished.
pub fn layout(width: i32, height: i32) -> Layout {
    let scaled = scaled_by;
    let by_width = width.max(1) * 100 / palette::BASE_WIDTH;
    let by_height = height.max(1) * 100 / palette::BASE_HEIGHT;
    let scale = by_width.min(by_height).clamp(60, 150);

    let card_width = scaled(palette::CARD_WIDTH, scale);
    let margin = scaled(palette::CONTENT_MARGIN, scale);
    let line_width = card_width - 2 * margin;
    let logo_size = scaled(palette::LOGO, scale);

    let logo = Rect::new((card_width - logo_size) / 2, scaled(palette::LOGO_TOP, scale), logo_size, logo_size);
    let title_y = logo.bottom() + scaled(2, scale);
    let title_height = GLYPH_HEIGHT * 2;
    let subtitle_y = title_y + title_height + scaled(2, scale);
    let user_label_y = subtitle_y + GLYPH_HEIGHT + scaled(10, scale);
    let user_value_y = user_label_y + GLYPH_HEIGHT + scaled(1, scale);
    let user_line_y = user_value_y + GLYPH_HEIGHT + scaled(2, scale);
    let password_label_y = user_line_y + scaled(10, scale);
    let password_value_y = password_label_y + GLYPH_HEIGHT + scaled(1, scale);
    let password_line_y = password_value_y + GLYPH_HEIGHT + scaled(2, scale);
    let error_y = password_line_y + scaled(10, scale);
    let footer_y = error_y + GLYPH_HEIGHT + scaled(8, scale);
    let content_bottom = footer_y + GLYPH_HEIGHT + scaled(12, scale);

    let card_height = content_bottom.max(scaled(palette::CARD_MIN_HEIGHT, scale));
    let card = Rect::new(
        (width - card_width) / 2,
        (height - card_height) / 2,
        card_width,
        card_height,
    );

    Layout {
        scale,
        card,
        radius: scaled(palette::CARD_RADIUS, scale),
        border: scaled(palette::CARD_BORDER, scale).max(1),
        logo,
        title_y,
        subtitle_y,
        user_label_y,
        user_value_y,
        user_line: Rect::new(margin, user_line_y, line_width, scaled(palette::UNDERLINE, scale).max(1)),
        password_label_y,
        password_value_y,
        password_line: Rect::new(
            margin,
            password_line_y,
            line_width,
            scaled(palette::UNDERLINE, scale).max(1),
        ),
        error_y,
        footer_y,
        hint_y: height - scaled(20, scale),
        centre: card_width / 2,
    }
}

/// The underline of the focused field, in card space.
pub fn underline(layout: &Layout, field: Field) -> Rect {
    match field {
        Field::User => layout.user_line,
        Field::Password => layout.password_line,
    }
}

/// The text block origin of a field value, in card space, at `scale` 1.
pub fn value_x(layout: &Layout, text: &str) -> i32 {
    centre_x(palette::CONTENT_MARGIN, layout.card.width - 2 * palette::CONTENT_MARGIN, text_width(text, 1))
}

/// A box blur with a sliding window, the operator the brief asks for.
///
/// The pass is separable: one horizontal run per row, then one vertical run per
/// column, so the cost is linear in the pixel count and not in the radius. Edge
/// pixels are repeated, which keeps a uniform picture uniform.
pub fn box_blur(pixels: &mut [u32], width: usize, height: usize, radius: usize) {
    if radius == 0 || width == 0 || height == 0 || pixels.len() < width * height {
        return;
    }
    let long = width.max(height);
    let mut source = alloc::vec![0u32; long];
    let mut target = alloc::vec![0u32; long];
    for y in 0..height {
        let row = &mut pixels[y * width..(y + 1) * width];
        source[..width].copy_from_slice(row);
        box_blur_line(&source[..width], &mut target[..width], radius);
        row.copy_from_slice(&target[..width]);
    }
    for x in 0..width {
        for y in 0..height {
            source[y] = pixels[y * width + x];
        }
        box_blur_line(&source[..height], &mut target[..height], radius);
        for y in 0..height {
            pixels[y * width + x] = target[y];
        }
    }
}

/// One line of the separable blur: a sliding window over clamped edge pixels.
fn box_blur_line(line: &[u32], out: &mut [u32], radius: usize) {
    let length = line.len();
    if length == 0 || radius == 0 || out.len() < length {
        return;
    }
    let edge = length as isize - 1;
    let at = |index: isize| -> u32 { line[index.clamp(0, edge) as usize] };
    let radius = radius as isize;
    let window = (2 * radius + 1) as u32;
    let mut sum = (0u32, 0u32, 0u32);
    let mut index = -radius;
    while index <= radius {
        let pixel = at(index);
        sum.0 += (pixel >> 16) & 0xFF;
        sum.1 += (pixel >> 8) & 0xFF;
        sum.2 += pixel & 0xFF;
        index += 1;
    }
    for position in 0..length {
        out[position] =
            0xFF00_0000 | ((sum.0 / window) << 16) | ((sum.1 / window) << 8) | (sum.2 / window);
        let leaving = at(position as isize - radius);
        let entering = at(position as isize + radius + 1);
        sum.0 = sum.0 - ((leaving >> 16) & 0xFF) + ((entering >> 16) & 0xFF);
        sum.1 = sum.1 - ((leaving >> 8) & 0xFF) + ((entering >> 8) & 0xFF);
        sum.2 = sum.2 - (leaving & 0xFF) + (entering & 0xFF);
    }
}

/// Darken one pixel by `percent`, keeping it opaque.
pub fn darken(pixel: u32, percent: u8) -> u32 {
    let keep = 100u32.saturating_sub(percent.min(100) as u32);
    let scale = |channel: u32| channel * keep / 100;
    0xFF00_0000
        | (scale((pixel >> 16) & 0xFF) << 16)
        | (scale((pixel >> 8) & 0xFF) << 8)
        | scale(pixel & 0xFF)
}

/// Darken a whole buffer.
pub fn darken_all(pixels: &mut [u32], percent: u8) {
    for pixel in pixels.iter_mut() {
        *pixel = darken(*pixel, percent);
    }
}

/// Opacity of the card while it fades out after a login.
pub fn fade_opacity(elapsed_ms: u64) -> u8 {
    if elapsed_ms >= palette::FADE_MS {
        return 0;
    }
    let done = (elapsed_ms * 255 / palette::FADE_MS) as u32;
    (255 - done) as u8
}

/// Alpha of the active underline while the password is checked: a triangle
/// wave between [`palette::PULSE_LOW`] and [`palette::PULSE_HIGH`].
pub fn pulse_alpha(elapsed_ms: u64) -> u8 {
    let phase = (elapsed_ms % palette::PULSE_MS) as u32;
    let half = (palette::PULSE_MS / 2) as u32;
    let (from, to) = if phase < half {
        (phase, half)
    } else {
        (palette::PULSE_MS as u32 - phase, half)
    };
    let span = palette::PULSE_HIGH - palette::PULSE_LOW;
    palette::PULSE_LOW + (span as u32 * from / to.max(1)) as u8
}
