//! The kernel side of the login screen: surfaces, font, framebuffer and keys.
//!
//! `login_screen/mod.rs` owns the numbers and the rules; this file draws them
//! with the compositor surfaces and the 13x15 font the boot banner already uses,
//! and runs the input loop. Every failure here ends in [`Outcome::Fallback`], so
//! the plain text prompt still asks when the card cannot be drawn.

use alloc::format;

use crate::gfx::icons::{self, Icon};
use crate::gfx::{self, font, tokens, widgets, Compositor, Rect, Surface};
use crate::login::{self, Auth};
use crate::login_screen::{
    self as card, palette, Decision, Env, ErrorLine, Event, Field, Form, Key, Layout,
};

use super::backdrop::Backdrop;

/// Layer of the blurred, darkened veil over the desktop, below the card.
const VEIL_Z: i32 = 90;
/// Layer of the card.
const CARD_Z: i32 = 100;
/// Milliseconds between two frames of the pulse and of the fade.
const FRAME_MS: u64 = 16;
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
        }
    }
    // The clock is decoration: without the surface the card still works.
    let clock_height = font::BIG_LINE + font::UI_LINE + 8;
    let clock = if layout.card.y > clock_height + 60 { compositor.add_surface(layout.card.width, clock_height) } else { None };
    let mut minute = None;
    if let Some(surface) = clock.and_then(|id| compositor.surface_mut(id)) {
        surface.z = CARD_Z;
        surface.x = layout.card.x;
        surface.y = layout.card.y - clock_height - 40;
        minute = paint_clock(surface);
    }
    let console = crate::splash::suspend_console();
    crate::splash::finish_boot_splash();
    let start = gfx::now_cycles();
    let backdrop = crate::wallpaper::boot::surface_id()
        .and_then(|id| compositor.surface(id))
        .and_then(Backdrop::from_wallpaper);
    if let Some(surface) = compositor.surface_mut(veil) {
        if let Some(backdrop) = backdrop {
            backdrop.paint(surface);
        } else {
            surface.pixels.fill(palette::FLAT_BACKGROUND);
        }
        surface.invalidate_all();
    }
    crate::kprintln!(
        "[login] screen     card {}x{} at {},{} | backdrop prepared in {} us",
        layout.card.width,
        layout.card.height,
        layout.card.x,
        layout.card.y,
        gfx::cycles_to_us(gfx::now_cycles().saturating_sub(start)),
    );

    let mut form = Form::new();
    let mut error = ErrorLine::None;
    let mut outcome = Outcome::Fallback;
    let mut first_frame = true;
    loop {
        if let Some(surface) = compositor.surface_mut(overlay) {
            paint_card(surface, &layout, &form, error, version, None);
        }
        if first_frame {
            compositor.reclaim_display();
            first_frame = false;
        } else {
            compose_and_present(compositor);
        }

        match form.handle(card::key_from_byte(crate::input::read_byte_with_idle(|| {
            let Some(now) = crate::apps::local_time() else { return; };
            if minute == Some(now.minute) { return; }
            if let Some(surface) = clock.and_then(|id| compositor.surface_mut(id)) {
                minute = paint_clock(surface);
                compose_and_present(compositor);
            }
        }))) {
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
                    fade_out(compositor, [Some(veil), Some(overlay), clock]);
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

    if let Some(id) = clock { compositor.remove_surface(id); }
    compositor.remove_surface(overlay);
    compositor.remove_surface(veil);
    compositor.reclaim_display();
    drop(console);
    if matches!(outcome, Outcome::Fallback) {
        crate::splash::release_surface();
    }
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

fn paint_card(
    surface: &mut Surface,
    layout: &Layout,
    form: &Form,
    error: ErrorLine,
    _version: &str,
    pulse: Option<u8>,
) {
    surface.pixels.fill(0);
    let frame = Rect::new(0, 0, surface.width, surface.height);
    surface.fill_round_rect(frame, layout.radius, card::CARD_COLOR);
    widgets::outline(surface, frame, layout.radius, tokens::HAIRLINE);
    // The mark and the name are one centred group.
    let title = font::title();
    let name = card::TITLE;
    let group = 28 + 12 + title.text_width(name);
    let left = centred(surface.width, group);
    icons::draw(surface, Icon::Angel, left, layout.title_y - 6, 28, tokens::PRIMARY);
    font::draw(surface, title, left + 40, layout.title_y - 6, name, tokens::PRIMARY);
    draw_small_text(surface, 26, layout.user_label_y, card::LABEL_USER, palette::MUTED);
    draw_small_text(surface, 26, layout.password_label_y, card::LABEL_PASSWORD, palette::MUTED);
    for field in [Field::User, Field::Password] {
        let rect = card::underline(layout, field);
        surface.fill_round_rect(rect, 8, 0xFF24_2424);
        let edge = if form.focus() == field {
            ((pulse.unwrap_or(255) as u32) << 24) | palette::ACCENT
        } else { tokens::HAIRLINE };
        widgets::outline(surface, rect, 8, edge);
    }
    let value = |field| { let rect = card::underline(layout, field); (rect, rect.y + (rect.height - font::ui().height) / 2) };
    let (rect, y) = value(Field::User);
    draw_text(surface, rect.x + 12, y, form.user(), palette::TEXT);
    if form.focus() == Field::User && form.enabled() {
        surface.fill_rect(Rect::new(rect.x + 13 + font::ui().text_width(form.user()), rect.y + 9, 2, rect.height - 18), tokens::PRIMARY);
    }
    let (rect, _) = value(Field::Password);
    draw_dots(surface, rect, form.dots(), form.focus() == Field::Password && form.enabled());
    let rect = card::underline(layout, Field::Unlock);
    let ready = !form.user().is_empty() && form.enabled();
    surface.fill_round_rect(rect, 8, if ready { tokens::PRIMARY } else { 0xFF2C_2C2C });
    if form.focus() == Field::Unlock { widgets::outline(surface, Rect::new(rect.x - 3, rect.y - 3, rect.width + 6, rect.height + 6), 11, tokens::SECONDARY); }
    let text = if pulse.is_some() { "Checking" } else { card::FOOTER };
    widgets::label(surface, font::ui(), rect, text, if ready { tokens::BASE } else { tokens::SECONDARY });
    let message = error.text();
    if !message.is_empty() {
        draw_small_text(surface, 26, layout.error_y + 4, &message, palette::ERROR);
    }
    surface.invalidate_all();
}

fn centred(width: i32, text_width: i32) -> i32 {
    card::centre_x(0, width, text_width)
}

/// One round mark for each character of the password.
fn draw_dots(surface: &mut Surface, rect: Rect, count: usize, caret: bool) {
    let shown = count.min(((rect.width - 32) / 14) as usize) as i32;
    for index in 0..shown {
        surface.fill_round_rect(Rect::new(rect.x + 13 + index * 14, rect.y + rect.height / 2 - 4, 8, 8), 4, tokens::PRIMARY);
    }
    if caret {
        surface.fill_rect(Rect::new(rect.x + 13 + shown * 14, rect.y + 9, 2, rect.height - 18), tokens::PRIMARY);
    }
}

fn draw_text(surface: &mut Surface, x: i32, y: i32, text: &str, colour: u32) {
    font::draw(surface, font::ui(), x, y, text, 0xFF00_0000 | (colour & 0x00FF_FFFF));
}

fn draw_small_text(surface: &mut Surface, x: i32, y: i32, text: &str, colour: u32) {
    font::draw(surface, font::small(), x, y, text, 0xFF00_0000 | (colour & 0x00FF_FFFF));
}

/// Time and date above the card. Returns the minute it shows.
fn paint_clock(surface: &mut Surface) -> Option<u8> {
    let now = crate::apps::local_time()?;
    surface.pixels.fill(0);
    let width = surface.width;
    font::draw_centred(surface, font::big(), 0, width, 0, &format!("{:02}:{:02}", now.hour, now.minute), tokens::PRIMARY);
    let date = format!("{}, {} {} {}", crate::apps::weekday_name(&now), now.day, crate::apps::month_name(now.month), now.year);
    font::draw_centred(surface, font::ui(), 0, width, font::BIG_LINE + 4, &date, tokens::SECONDARY);
    surface.invalidate_all();
    Some(now.minute)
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
fn fade_out(compositor: &mut Compositor, ids: [Option<u32>; 3]) {
    let mut elapsed = 0;
    while elapsed <= palette::FADE_MS {
        let opacity = card::fade_opacity(elapsed);
        for id in ids.into_iter().flatten() {
            if let Some(surface) = compositor.surface_mut(id) {
                surface.set_opacity(opacity);
            }
        }
        compose_and_present(compositor);
        crate::sched::sleep_ms(FRAME_MS);
        elapsed += FRAME_MS;
    }
}
