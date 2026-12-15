//! Host tests for `kernel/src/login_screen/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This file compiles the compositor core, the login rules and the
//! screen module into one host binary:
//!
//!   rustc --edition 2021 --test tests/login_screen.rs -o build/login_screen_test
//!   ./build/login_screen_test
//!
//! `paint.rs` is not part of the host build: it needs the framebuffer, the font
//! and the input path. What is tested here is everything it draws from: the
//! palette and the layout numbers at two screen sizes, the focus order, the dot
//! masking, the error and lockout lines, the fallback decision, the box blur,
//! the darkening and the fade.

#![allow(dead_code)]

extern crate alloc;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;
#[path = "../kernel/src/crypto.rs"]
mod crypto;
#[path = "../kernel/src/login.rs"]
mod login;
#[path = "../kernel/src/login_screen/mod.rs"]
mod login_screen;

use gfx::Rect;
use login::{Auth, PASSWORD_MAX};
use login_screen::{
    box_blur, centre_x, darken, darken_all, decide, fade_opacity, key_from_byte, layout,
    palette, pulse_alpha, text_width, Decision, Env, ErrorLine, Event, Field, Form, Key, Reason,
};

fn type_text(form: &mut Form, text: &str) -> Event {
    let mut event = Event::None;
    for byte in text.bytes() {
        event = form.handle(Key::Character(byte));
    }
    event
}

/// A 1024x768 layout, the size the design numbers are written for.
fn desktop() -> login_screen::Layout {
    layout(1024, 768)
}

// ---------------------------------------------------------------------------
// Layout numbers
// ---------------------------------------------------------------------------

#[test]
fn card_keeps_its_design_width_and_centres() {
    let card = desktop();
    assert_eq!(card.card.width, palette::CARD_WIDTH, "design width");
    assert_eq!(card.card.x, (1024 - palette::CARD_WIDTH) / 2, "centred");
    assert_eq!(card.card.y, (768 - card.card.height) / 2, "centred");
    assert_eq!(card.radius, palette::CARD_RADIUS);
    assert_eq!(card.border, palette::CARD_BORDER);
    assert_eq!(card.scale, 100);
}

#[test]
fn logo_sits_at_the_top_of_the_card() {
    let card = desktop();
    assert_eq!(card.logo.width, palette::LOGO);
    assert_eq!(card.logo.height, palette::LOGO);
    assert_eq!(card.logo.y, palette::LOGO_TOP, "24 px from the card top");
    assert_eq!(card.logo.x, (card.card.width - palette::LOGO) / 2, "centred");
}

#[test]
fn the_stack_runs_from_logo_to_footer() {
    let card = desktop();
    assert!(card.logo.bottom() < card.title_y, "title under the logo");
    assert!(card.title_y < card.subtitle_y, "subtitle under the title");
    assert!(card.subtitle_y < card.user_label_y, "user label");
    assert!(card.user_label_y < card.user_value_y, "value under its label");
    assert!(card.user_value_y < card.user_line.y, "underline under the value");
    assert!(card.user_line.y < card.password_label_y, "password label");
    assert!(card.password_label_y < card.password_value_y);
    assert!(card.password_value_y < card.password_line.y);
    assert!(card.password_line.y < card.error_y, "error under the fields");
    assert!(card.error_y < card.footer_y, "footer under the error line");
    assert_eq!(card.user_line.height, palette::UNDERLINE);
    assert_eq!(card.password_line.height, palette::UNDERLINE);
}

#[test]
fn the_card_is_tall_enough_for_its_own_footer() {
    let card = desktop();
    assert!(
        card.footer_y + login_screen::GLYPH_HEIGHT < card.card.height,
        "the footer must not fall off the card"
    );
    assert!(
        card.card.height >= palette::CARD_MIN_HEIGHT,
        "never shorter than the design height"
    );
}

#[test]
fn a_second_screen_size_scales_the_same_numbers() {
    let card = layout(800, 600);
    // 800/1024 = 78 %, 600/768 = 78 %.
    assert_eq!(card.scale, 78);
    assert_eq!(card.card.width, 328);
    assert_eq!(card.card.x, (800 - 328) / 2);
    assert_eq!(card.radius, 11);
    assert_eq!(card.logo.width, 75);
    assert!(card.card.height < desktop().card.height, "smaller screen, smaller card");
    assert!(
        card.card.height + 2 * palette::SCREEN_MARGIN <= 600,
        "card and its margin fit the screen"
    );
    assert!(card.footer_y + login_screen::GLYPH_HEIGHT < card.card.height);
}

#[test]
fn text_metrics_match_the_embedded_font() {
    // 13 px cell plus a 1 px gap, at scale 2.
    assert_eq!(text_width("AngelOS", 2), 7 * 28 - 2);
    assert_eq!(text_width("", 1), 0);
    assert_eq!(centre_x(0, 420, 194), (420 - 194) / 2);
    assert_eq!(centre_x(0, 420, 0), 210);
}

#[test]
fn palette_matches_the_terminal_widget() {
    assert_eq!(palette::ACCENT, 0x00FF_C14D, "the terminal accent");
    assert_eq!(palette::FLAT_BACKGROUND, gfx::BACKGROUND, "the flat background");
    assert_eq!(palette::CARD_ALPHA, 24);
}

// ---------------------------------------------------------------------------
// The form
// ---------------------------------------------------------------------------

#[test]
fn tab_moves_the_focus_in_order() {
    let mut form = Form::new();
    assert_eq!(form.focus(), Field::User, "the user field asks first");
    assert_eq!(form.handle(Key::Tab), Event::Redraw);
    assert_eq!(form.focus(), Field::Password);
    assert_eq!(form.handle(Key::Tab), Event::Redraw);
    assert_eq!(form.focus(), Field::User);
}

#[test]
fn enter_submits_from_either_field() {
    let mut form = Form::new();
    assert_eq!(form.handle(Key::Enter), Event::Submit);
    form.handle(Key::Tab);
    assert_eq!(form.focus(), Field::Password);
    assert_eq!(form.handle(Key::Enter), Event::Submit, "Enter works here too");
}

#[test]
fn the_user_name_is_echoed_and_the_password_is_dots() {
    let mut form = Form::new();
    type_text(&mut form, "root");
    form.handle(Key::Tab);
    type_text(&mut form, "secret");
    assert_eq!(form.user(), "root");
    assert_eq!(form.dots(), 6, "one dot per character");
    let (user, password) = form.credentials();
    assert_eq!(user, "root");
    assert_eq!(password, "secret");
    // Nothing the screen draws carries the password.
    for text in [
        ErrorLine::Wrong.text(),
        ErrorLine::Wait(30).text(),
        login_screen::subtitle("0.1.0"),
        alloc::string::String::from(login_screen::TITLE),
        alloc::string::String::from(login_screen::FOOTER),
    ] {
        assert!(!text.contains("secret"), "the password stays off the glass");
    }
}

#[test]
fn backspace_takes_one_dot_and_stops_at_empty() {
    let mut form = Form::new();
    form.handle(Key::Tab);
    type_text(&mut form, "abc");
    assert_eq!(form.dots(), 3);
    assert_eq!(form.handle(Key::Backspace), Event::Redraw);
    assert_eq!(form.dots(), 2);
    form.handle(Key::Backspace);
    form.handle(Key::Backspace);
    assert_eq!(form.dots(), 0);
    assert_eq!(form.handle(Key::Backspace), Event::None, "nothing to delete");
}

#[test]
fn characters_go_to_the_focused_field_only() {
    let mut form = Form::new();
    type_text(&mut form, "ro");
    form.handle(Key::Tab);
    type_text(&mut form, "pw");
    assert_eq!(form.user(), "ro", "typing in the password left the name alone");
    assert_eq!(form.dots(), 2);
}

#[test]
fn the_password_length_is_capped() {
    let mut form = Form::new();
    form.handle(Key::Tab);
    for _ in 0..PASSWORD_MAX + 5 {
        form.handle(Key::Character(b'a'));
    }
    assert_eq!(form.dots(), PASSWORD_MAX);
}

#[test]
fn escape_and_ctrl_c_leave_the_card() {
    assert_eq!(key_from_byte(0x1B), Key::Console);
    assert_eq!(key_from_byte(0x03), Key::Console);
    let mut form = Form::new();
    assert_eq!(form.handle(Key::Console), Event::Console);
}

// ---------------------------------------------------------------------------
// The error line
// ---------------------------------------------------------------------------

#[test]
fn a_wrong_password_gets_one_line_and_no_hint() {
    assert_eq!(ErrorLine::Wrong.text(), "wrong user or password");
    assert!(!ErrorLine::Wrong.blocks());
    // Every refusal reads the same: no account name, no reason.
    for auth in [
        Auth::WrongPassword,
        Auth::UnknownUser,
        Auth::EmptyPassword,
        Auth::NoPassword,
        Auth::Disabled,
    ] {
        assert_eq!(ErrorLine::from_auth(auth), ErrorLine::Wrong);
    }
    assert_eq!(ErrorLine::from_auth(Auth::Ok), ErrorLine::None);
}

#[test]
fn the_lockout_counts_seconds_in_the_same_line() {
    let line = ErrorLine::Wait(30);
    assert_eq!(line.text(), "locked, 30 s");
    assert!(line.blocks(), "the fields stay disabled during the wait");
    assert_eq!(
        ErrorLine::from_auth(Auth::LockedOut { wait_secs: 7 }).text(),
        "locked, 7 s"
    );
    assert_eq!(ErrorLine::Checking.text(), "", "no text while checking");
}

#[test]
fn locked_fields_ignore_keys_but_not_escape() {
    let mut form = Form::new();
    form.handle(Key::Tab);
    type_text(&mut form, "abc");
    form.set_enabled(false);
    assert_eq!(form.handle(Key::Character(b'x')), Event::None);
    assert_eq!(form.handle(Key::Backspace), Event::None);
    assert_eq!(form.handle(Key::Enter), Event::None);
    assert_eq!(form.dots(), 3, "the field did not change");
    assert_eq!(form.handle(Key::Console), Event::Console, "the way out stays open");
    form.set_enabled(true);
    assert_eq!(form.handle(Key::Character(b'x')), Event::Redraw);
}

#[test]
fn a_refusal_clears_the_password_and_keeps_the_name() {
    let mut form = Form::new();
    type_text(&mut form, "root");
    form.handle(Key::Tab);
    type_text(&mut form, "wrong");
    form.clear_password();
    form.focus_password();
    assert_eq!(form.dots(), 0);
    assert_eq!(form.user(), "root");
    assert_eq!(form.focus(), Field::Password, "the retry starts here");
}

// ---------------------------------------------------------------------------
// The fallback decision
// ---------------------------------------------------------------------------

fn env(compositor: bool, framebuffer: bool, width: i32, height: i32) -> Env {
    Env {
        compositor,
        framebuffer,
        width,
        height,
    }
}

#[test]
fn the_card_is_drawn_only_when_the_machine_can_hold_it() {
    assert_eq!(decide(env(true, true, 1024, 768), false), Decision::Card);
    assert_eq!(decide(env(true, true, 800, 600), false), Decision::Card);
    assert_eq!(
        decide(env(false, true, 1024, 768), false),
        Decision::Text(Reason::NoCompositor)
    );
    assert_eq!(
        decide(env(true, false, 1024, 768), false),
        Decision::Text(Reason::NoFramebuffer)
    );
    assert_eq!(
        decide(env(true, true, 320, 240), false),
        Decision::Text(Reason::ScreenTooSmall)
    );
    assert_eq!(
        decide(env(true, true, 640, 400), false),
        Decision::Text(Reason::ScreenTooSmall),
        "too short for the card even if wide enough"
    );
    assert_eq!(
        decide(env(true, true, 1024, 768), true),
        Decision::Text(Reason::SetupPending),
        "the first boot keeps the text setup screen"
    );
}

// ---------------------------------------------------------------------------
// The background
// ---------------------------------------------------------------------------

fn picture(width: usize, height: usize, colour: u32) -> alloc::vec::Vec<u32> {
    alloc::vec![colour; width * height]
}

#[test]
fn the_blur_keeps_a_flat_wallpaper_flat() {
    let mut pixels = picture(24, 16, 0xFF20_3040);
    box_blur(&mut pixels, 24, 16, 12);
    assert!(pixels.iter().all(|pixel| *pixel == 0xFF20_3040));
}

#[test]
fn the_blur_spreads_one_pixel_and_stays_symmetric() {
    let (width, height) = (33, 33);
    let mut pixels = picture(width, height, 0xFF00_0000);
    pixels[16 * width + 16] = 0xFFFF_FFFF;
    box_blur(&mut pixels, width, height, 2);
    assert_eq!(pixels[16 * width + 16], 0xFF0A_0A0A, "255 over the 5x5 window: 255 / 25");
    assert_eq!(pixels[14 * width + 14], 0xFF0A_0A0A, "the box is square");
    assert_eq!(pixels[13 * width + 13], 0xFF00_0000, "outside the box stays dark");
    assert_eq!(pixels[16 * width + 13], pixels[16 * width + 19], "mirror in x");
    assert_eq!(pixels[13 * width + 16], pixels[19 * width + 16], "mirror in y");
    assert_eq!(pixels[13 * width + 13], pixels[19 * width + 19], "mirror in both");
    assert_eq!(pixels[0], 0xFF00_0000, "the corners stay dark");
}

#[test]
fn radius_zero_and_a_short_buffer_change_nothing() {
    let (width, height) = (5, 4);
    let mut pixels = picture(width, height, 0xFF11_2233);
    pixels[7] = 0xFFFF_FFFF;
    let before = pixels.clone();
    box_blur(&mut pixels, width, height, 0);
    assert_eq!(pixels, before, "radius 0 is the identity");
    box_blur(&mut pixels[..3], width, height, 2);
    assert_eq!(pixels[..3], before[..3], "a buffer that is too short is left alone");
}

#[test]
fn the_wallpaper_is_darkened_by_the_design_amount() {
    assert_eq!(darken(0xFFFF_FFFF, 40), 0xFF99_9999, "255 * 0.6 = 153");
    assert_eq!(darken(0xFF00_0000, 40), 0xFF00_0000, "black stays black");
    assert_eq!(darken(0xFF00_00FF, 100), 0xFF00_0000, "100 % is black");
    assert_eq!(darken(0xFF12_3456, 0), 0xFF12_3456, "0 % changes nothing");
    let mut pixels = picture(2, 2, 0xFFFF_FFFF);
    darken_all(&mut pixels, 40);
    assert!(pixels.iter().all(|pixel| *pixel == 0xFF99_9999));
}

#[test]
fn the_card_fades_out_in_two_hundred_milliseconds() {
    assert_eq!(fade_opacity(0), 255, "fully there at the start");
    assert_eq!(fade_opacity(100), 128);
    assert_eq!(fade_opacity(palette::FADE_MS), 0, "gone at 200 ms");
    assert_eq!(fade_opacity(1_000), 0, "and stays gone");
    assert!(fade_opacity(120) < fade_opacity(80), "monotonic");
}

#[test]
fn the_checking_underline_pulses_between_two_alphas() {
    assert_eq!(pulse_alpha(0), palette::PULSE_LOW);
    assert_eq!(pulse_alpha(palette::PULSE_MS / 2), palette::PULSE_HIGH);
    assert_eq!(pulse_alpha(palette::PULSE_MS), palette::PULSE_LOW, "one wave");
    let middle = pulse_alpha(palette::PULSE_MS / 4);
    assert!(middle > palette::PULSE_LOW && middle < palette::PULSE_HIGH);
}

// ---------------------------------------------------------------------------
// Rects
// ---------------------------------------------------------------------------

#[test]
fn the_underline_follows_the_focus() {
    let card = desktop();
    let user = login_screen::underline(&card, Field::User);
    let password = login_screen::underline(&card, Field::Password);
    assert_eq!(user.y, card.user_line.y);
    assert_eq!(password.y, card.password_line.y);
    assert!(user.y < password.y);
    assert_eq!(user.height, 1);
    let card_rect: Rect = card.card;
    assert_eq!(
        user.x + user.width,
        card_rect.width - palette::CONTENT_MARGIN,
        "the line stops at the content margin"
    );
}
