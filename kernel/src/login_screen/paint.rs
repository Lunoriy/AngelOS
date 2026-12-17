//! The kernel side of the login screen: surfaces, font, framebuffer and keys.
//!
//! `login_screen/mod.rs` owns the numbers and the rules; this file draws them
//! with the compositor surfaces and the 13x15 font the boot banner already uses,
//! and runs the input loop. Every failure here ends in [`Outcome::Fallback`], so
//! the plain text prompt still asks when the card cannot be drawn.

use crate::gfx::{self, font, Compositor, Rect, Surface};
use crate::login::{self, Auth};
use crate::login_screen::{
    self as card, palette, Decision, Env, ErrorLine, Event, Field, Form, Key, Layout,
};

/// Layer of the blurred, darkened veil over the desktop, below the card.
const VEIL_Z: i32 = 90;
/// Layer of the card.
const CARD_Z: i32 = 100;
/// Milliseconds between two frames of the pulse and of the fade.
const FRAME_MS: u64 = 16;
/// Radius of the box blur behind the card: the radius the terminal window asks
/// the compositor for, so the card and the window under it share one blur.
const VEIL_BLUR: i32 = crate::terminal::platform::BLUR_RADIUS;
/// Frames the checking pulse shows before the blocking password check starts.
const PULSE_FRAMES: u64 = 4;

/// How the login ended.
pub enum Outcome {
    /// A password was accepted; the caller may start the shell.
    Signed,
    /// The card was not drawn or was left with Esc; the caller asks in text.
    Fallback,
}

/// Draw the login card and run it until a login succeeds or the card gives up.
pub fn run<V: login::Verifier>(version: &str, verifier: &mut V, now: fn() -> u64) -> Outcome {
    let Some(compositor) = gfx::platform::compositor() else {
        return Outcome::Fallback;
    };
    let env = Env {
        compositor: true,
        framebuffer: compositor.target().is_some(),
        width: compositor.width(),
        height: compositor.height(),
    };
    // The first boot belongs to the text prompt: it sets the root password, and
    // a screen with no password to check would only repeat its own error line.
    let setup = verifier.setup_account().is_some();
    if let Decision::Text(reason) = card::decide(env, setup) {
        crate::kprintln!("[login] screen     text prompt: {}", reason_text(reason));
        return Outcome::Fallback;
    }

    let layout = card::layout(env.width, env.height);
    let Some(veil) = compositor.add_surface(env.width, env.height) else {
        crate::kprintln!("[login] screen     text prompt: veil surface refused");
        return Outcome::Fallback;
    };
    let Some(overlay) = compositor.add_surface(layout.card.width, layout.card.height) else {
        compositor.remove_surface(veil);
        crate::kprintln!("[login] screen     text prompt: card surface refused");
        return Outcome::Fallback;
    };
    for (id, z, x, y) in [
        (veil, VEIL_Z, 0, 0),
        (overlay, CARD_Z, layout.card.x, layout.card.y),
    ] {
        if let Some(surface) = compositor.surface_mut(id) {
            surface.z = z;
            surface.x = x;
            surface.y = y;
            if id == overlay { surface.set_blur_radius(24); }
        }
    }
    paint_veil(compositor, veil, &layout);
    crate::kprintln!(
        "[login] screen     card {}x{} at {},{} | blur {} px",
        layout.card.width,
        layout.card.height,
        layout.card.x,
        layout.card.y,
        VEIL_BLUR,
    );

    let mut form = Form::new();
    let mut error = ErrorLine::None;
    let mut outcome = Outcome::Fallback;
    loop {
        if let Some(surface) = compositor.surface_mut(overlay) {
            paint_card(surface, &layout, &form, error, version, None);
        }
        compose_and_present(compositor);

        match form.handle(card::key_from_byte(crate::input::read_byte())) {
            Event::None | Event::Redraw => {}
            Event::Console => break,
            Event::Submit => {
                if error.blocks() {
                    continue;
                }
                pulse(compositor, overlay, &layout, &form, version);
                let auth = {
                    let (name, password) = form.credentials();
                    verifier.authenticate(name, password, now())
                };
                if auth.accepted() {
                    fade_out(compositor, [veil, overlay]);
                    outcome = Outcome::Signed;
                    break;
                }
                match auth {
                    Auth::LockedOut { wait_secs } => {
                        // The countdown paints its own line; the loop's error
                        // line goes back to empty when the wait is over.
                        form.clear_password();
                        form.set_enabled(false);
                        if !countdown(compositor, overlay, &layout, &mut form, version, wait_secs) {
                            break;
                        }
                        form.set_enabled(true);
                        form.focus_password();
                        error = ErrorLine::None;
                    }
                    _ => {
                        error = ErrorLine::from_auth(auth);
                        form.clear_password();
                        form.focus_password();
                    }
                }
            }
        }
    };

    compositor.remove_surface(overlay);
    compositor.remove_surface(veil);
    // A surface that fades to nothing leaves its last frame on screen when only
    // its own rectangle is presented again. Repaint the whole screen from the
    // surfaces that remain, so the shell starts on a clean picture.
    compositor.invalidate_all();
    compose_and_present(compositor);
    outcome
}

fn reason_text(reason: card::Reason) -> &'static str {
    match reason {
        card::Reason::NoCompositor => "no compositor",
        card::Reason::NoFramebuffer => "no framebuffer target",
        card::Reason::ScreenTooSmall => "screen too small for the card",
        card::Reason::SurfaceRefused => "surface refused",
        card::Reason::SetupPending => "root has no password yet",
    }
}

fn compose_and_present(compositor: &mut Compositor) {
    compositor.compose();
    compositor.present();
}

/// Fill the veil with the darkening colour and the console hint, and ask the
/// compositor for the terminal's box blur.
///
/// The blur runs in the compositor on the pixels behind the surface, so what is
/// blurred is the desktop wallpaper and the boot log underneath the card: the
/// picture the operator was looking at, which is the wallpaper this machine
/// actually has. One surface does both halves of the brief, because its pixels
/// darken and its blur radius blurs.
fn paint_veil(compositor: &mut Compositor, id: u32, _layout: &Layout) {
    if let Some(surface) = compositor.surface_mut(id) {
        surface.fill_rect(Rect::new(0, 0, surface.width, surface.height), 0xFF00_0000);
    }
}

fn paint_card(
    surface: &mut Surface,
    layout: &Layout,
    form: &Form,
    error: ErrorLine,
    _version: &str,
    pulse: Option<u8>,
) {
    surface.pixels.fill(0);
    let border = Rect::new(0, 0, surface.width, surface.height);
    surface.fill_round_rect(border, layout.radius, 0xFF40_4040);
    surface.clear_rect(Rect::new(1, 1, surface.width - 2, surface.height - 2));
    surface.fill_round_rect(Rect::new(1, 1, surface.width - 2, surface.height - 2),
        layout.radius - 1, card::CARD_COLOR);
    draw_text(surface, centred(surface.width, font::ui().text_width(card::TITLE)),
        layout.title_y, card::TITLE, 1, palette::TEXT);
    draw_text(surface, 24, layout.user_label_y, card::LABEL_USER, 1, palette::MUTED);
    draw_text(surface, 24, layout.password_label_y, card::LABEL_PASSWORD, 1, palette::MUTED);
    for field in [Field::User, Field::Password, Field::Unlock] {
        let rect = card::underline(layout, field);
        let focused = form.focus() == field;
        let edge = if focused {
            ((pulse.unwrap_or(255) as u32) << 24) | palette::ACCENT
        } else { 0xFF40_4040 };
        surface.fill_rect(rect, edge);
        surface.fill_rect(Rect::new(rect.x + 1, rect.y + 1,
            rect.width - 2, rect.height - 2), 0xFF24_2424);
    }
    draw_text(surface, 32, layout.user_value_y, form.user(), 1, palette::TEXT);
    draw_dots(surface, layout, form.dots());
    draw_text(surface, centred(surface.width, font::ui().text_width(card::FOOTER)),
        layout.footer_y + 10, card::FOOTER, 1, palette::TEXT);
    let message = error.text();
    if !message.is_empty() {
        draw_small_text(surface, 24, layout.error_y, &message, palette::ERROR);
    }
    surface.invalidate_all();
}

fn centred(width: i32, text_width: i32) -> i32 {
    card::centre_x(0, width, text_width)
}

fn draw_dots(surface: &mut Surface, layout: &Layout, count: usize) {
    let shown = count.min(20);
    for index in 0..shown {
        let x = 32 + index as i32 * 12;
        draw_text(surface, x, layout.password_value_y, "*", 1, palette::TEXT);
    }
    if count > 20 {
        draw_text(surface, 32 + 20 * 12, layout.password_value_y,
            "...", 1, palette::TEXT);
    }
}

fn draw_text(surface: &mut Surface, x: i32, y: i32, text: &str, _scale: i32, colour: u32) {
    font::draw(surface, font::ui(), x, y, text, 0xFF00_0000 | (colour & 0x00FF_FFFF));
}

fn draw_small_text(surface: &mut Surface, x: i32, y: i32, text: &str, colour: u32) {
    font::draw(surface, font::ui(), x, y, text, 0xFF00_0000 | (colour & 0x00FF_FFFF));
}

/// Show the pulse while the password is checked. The check itself blocks this
/// CPU, so the pulse runs before it and not during it.
fn pulse(compositor: &mut Compositor, id: u32, layout: &Layout, form: &Form, version: &str) {
    for frame in 0..PULSE_FRAMES {
        let alpha = card::pulse_alpha(frame * FRAME_MS);
        if let Some(surface) = compositor.surface_mut(id) {
            paint_card(surface, layout, form, ErrorLine::Checking, version, Some(alpha));
        }
        compose_and_present(compositor);
        crate::sched::sleep_ms(FRAME_MS);
    }
}

/// Count the lockout down in the error line. Returns false when Esc ends it.
fn countdown(
    compositor: &mut Compositor,
    id: u32,
    layout: &Layout,
    form: &mut Form,
    version: &str,
    seconds: u64,
) -> bool {
    let mut left = seconds;
    while left > 0 {
        if let Some(surface) = compositor.surface_mut(id) {
            paint_card(surface, layout, form, ErrorLine::Wait(left), version, None);
        }
        compose_and_present(compositor);
        let slices = 10;
        for _ in 0..slices {
            if let Key::Console = card::key_from_byte(crate::input::try_read().unwrap_or(0)) {
                return false;
            }
            crate::sched::sleep_ms(1000 / slices);
        }
        left -= 1;
    }
    true
}

/// Fade the card and the wallpaper out over [`palette::FADE_MS`].
fn fade_out(compositor: &mut Compositor, ids: [u32; 2]) {
    let mut elapsed = 0;
    while elapsed <= palette::FADE_MS {
        let opacity = card::fade_opacity(elapsed);
        for id in ids {
            if let Some(surface) = compositor.surface_mut(id) {
                surface.set_opacity(opacity);
            }
        }
        compose_and_present(compositor);
        crate::sched::sleep_ms(FRAME_MS);
        elapsed += FRAME_MS;
    }
}
