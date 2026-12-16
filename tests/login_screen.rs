#![allow(dead_code)]
extern crate alloc;

#[path = "../kernel/src/gfx/mod.rs"] mod gfx;
#[path = "../kernel/src/crypto.rs"] mod crypto;
#[path = "../kernel/src/login.rs"] mod login;
#[path = "../kernel/src/login_screen/mod.rs"] mod login_screen;

use gfx::Rect;
use login::{Auth, NAME_MAX, PASSWORD_MAX};
use login_screen::{decide, key_from_byte, layout, palette, Decision, Env,
    ErrorLine, Event, Field, Form, Key, Reason};

#[test]
fn fixed_card_geometry_at_both_outputs() {
    let wide = layout(1280, 800);
    assert_eq!(wide.card, Rect::new(440, 240, 400, 320));
    assert_eq!(wide.logo, Rect::new(140, 24, 120, 40));
    assert_eq!(wide.user_label_y, 88);
    assert_eq!(wide.user_line, Rect::new(24, 108, 352, 36));
    assert_eq!(wide.password_label_y, 156);
    assert_eq!(wide.password_line, Rect::new(24, 176, 352, 36));
    assert_eq!(wide.error_y, 220);
    assert_eq!(login_screen::underline(&wide, Field::Unlock), Rect::new(24, 252, 352, 36));
    let small = layout(1024, 768);
    assert_eq!(small.card, Rect::new(336, 224, 352, 320));
    assert_eq!(small.radius, 16);
}

#[test]
fn monochrome_material_and_error_wording() {
    assert_eq!(login_screen::CARD_COLOR, 0xE010_1010);
    assert_eq!(palette::CARD_RADIUS, 16);
    assert_eq!(palette::ACCENT, 0x00FF_FFFF);
    assert_eq!(ErrorLine::Wrong.text(), "Invalid username or password");
    for auth in [Auth::WrongPassword, Auth::UnknownUser, Auth::EmptyPassword,
        Auth::NoPassword, Auth::Disabled] {
        assert_eq!(ErrorLine::from_auth(auth), ErrorLine::Wrong);
    }
    assert!(ErrorLine::Wait(30).blocks());
}

#[test]
fn focus_moves_through_three_controls_and_escape_clears_password() {
    let mut form = Form::new();
    assert_eq!(form.focus(), Field::User);
    for byte in b"luna" { assert_eq!(form.handle(Key::Character(*byte)), Event::Redraw); }
    form.handle(Key::Tab);
    assert_eq!(form.focus(), Field::Password);
    for byte in b"secret" { form.handle(Key::Character(*byte)); }
    assert_eq!(form.dots(), 6);
    assert_eq!(key_from_byte(0x1B), Key::Escape);
    assert_eq!(form.handle(Key::Escape), Event::Redraw);
    assert!(form.password_empty());
    form.handle(Key::Tab);
    assert_eq!(form.focus(), Field::Unlock);
    assert_eq!(form.handle(Key::Enter), Event::Submit);
    form.handle(Key::Tab);
    assert_eq!(form.focus(), Field::User);
}

#[test]
fn changing_user_discards_the_previous_secret() {
    let mut form = Form::new();
    form.handle(Key::Character(b'a'));
    form.handle(Key::Tab);
    form.handle(Key::Character(b'x'));
    form.handle(Key::Tab);
    form.handle(Key::Tab);
    form.handle(Key::Character(b'b'));
    assert_eq!(form.user(), "ab");
    assert!(form.password_empty());
}

#[test]
fn form_limits_and_lockout() {
    let mut form = Form::new();
    for _ in 0..NAME_MAX + 2 { form.handle(Key::Character(b'a')); }
    assert_eq!(form.user().len(), NAME_MAX);
    form.handle(Key::Tab);
    for _ in 0..PASSWORD_MAX + 2 { form.handle(Key::Character(b'b')); }
    assert_eq!(form.dots(), PASSWORD_MAX);
    form.set_enabled(false);
    assert_eq!(form.handle(Key::Enter), Event::None);
    assert_eq!(form.handle(Key::Character(b'c')), Event::None);
    assert_eq!(form.handle(Key::Escape), Event::Redraw);
    assert!(form.password_empty());
}

#[test]
fn graphical_login_requires_display_and_existing_password() {
    let env = Env { compositor: true, framebuffer: true, width: 1280, height: 800 };
    assert_eq!(decide(env, false), Decision::Card);
    assert_eq!(decide(env, true), Decision::Text(Reason::SetupPending));
    assert_eq!(decide(Env { framebuffer: false, ..env }, false),
        Decision::Text(Reason::NoFramebuffer));
    assert_eq!(decide(Env { width: 320, height: 240, ..env }, false),
        Decision::Text(Reason::ScreenTooSmall));
}
