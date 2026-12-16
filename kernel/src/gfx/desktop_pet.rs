//! Mai is a non-interactive compositor surface, owned by the kernel shell.
//! It has no login, input capture, disk access, or network activity of its own.

use super::{pet_model as model, platform, Rect};
use model::{Gesture, Patrol, Player};

const ATLAS: &[u8; model::FRAME_COUNT * model::FRAME_BYTES] =
    include_bytes!(concat!(env!("OUT_DIR"), "/mai.argb"));
const INSET: i32 = 12;
const Z: i32 = i32::MAX - 1; // Above windows, directly below the cursor.
const UPDATE_MS: u64 = 34; // Limit sprite sampling independently of the PIT/LAPIC rate.

struct Overlay {
    id: u32,
    player: Player,
    x: i32,
    y: i32,
    home_x: i32,
    patrol: Option<Patrol>,
    frame: usize,
    next_update: u64,
}

static mut OVERLAY: Option<Overlay> = None;

fn state() -> &'static mut Option<Overlay> {
    // SAFETY: only the post-login kernel shell command and that same shell's
    // input wait loop call this module. No interrupt, syscall, or AP calls here.
    unsafe { &mut *core::ptr::addr_of_mut!(OVERLAY) }
}

fn now_ms() -> u64 {
    crate::interrupts::ticks().saturating_mul(1000) / u64::from(crate::interrupts::tick_hz().max(1))
}

fn show() -> Result<(), &'static str> {
    if !crate::auth_gate::is_unlocked() {
        return Err("unavailable before login");
    }
    if crate::terminal::platform::window().is_empty() {
        return Err("unavailable without the compositor terminal");
    }
    let slot = state();
    if slot.is_some() {
        return Ok(());
    }
    let compositor = platform::compositor().ok_or("no compositor")?;
    let width = model::WIDTH as i32;
    let height = model::HEIGHT as i32;
    let x = compositor.width() - width - INSET;
    let y = compositor.height() - height - INSET;
    if x < 0 || y < 0 {
        return Err("framebuffer too small");
    }
    let pointer = compositor.cursor();
    let id = compositor
        .add_surface(width, height)
        .ok_or("surface unavailable")?;
    let surface = compositor.surface_mut(id).expect("just allocated");
    surface.move_to(x, y);
    surface.z = Z;
    if !model::copy_frame(ATLAS, 0, &mut surface.pixels) {
        compositor.remove_surface(id);
        return Err("invalid sprite frame");
    }
    let now = now_ms();
    *slot = Some(Overlay {
        id,
        player: Player::new(now, pointer),
        x,
        y,
        home_x: x,
        patrol: None,
        frame: 0,
        next_update: now,
    });
    let _ = compositor.frame();
    Ok(())
}

fn hide() {
    if let Some(overlay) = state().take() {
        if let Some(compositor) = platform::compositor() {
            compositor.remove_surface(overlay.id);
            let _ = compositor.frame();
        }
    }
}

/// Called from the prompt's blocking input loop, not from interrupt context or
/// a fullscreen app's input loop. Unchanged frames cause no damage or present.
pub fn tick() {
    let slot = state();
    let Some(overlay) = slot.as_mut() else {
        return;
    };
    let now = now_ms();
    if now < overlay.next_update {
        return;
    }
    overlay.next_update = now.saturating_add(UPDATE_MS);
    let Some(compositor) = platform::compositor() else {
        return;
    };
    let pointer = compositor.cursor();
    let (x, frame) = if let Some(patrol) = &overlay.patrol {
        let sample = patrol.sample(now);
        if sample.done {
            overlay.patrol = None;
            overlay.player = Player::new(now, pointer);
        }
        (sample.x, sample.frame)
    } else {
        let face = (
            overlay.x + model::WIDTH as i32 / 2,
            overlay.y + model::HEIGHT as i32 * 2 / 5,
        );
        overlay.player.observe(pointer, face, now);
        (overlay.x, overlay.player.frame(now))
    };
    if frame == overlay.frame && x == overlay.x {
        return;
    }
    let Some(surface) = compositor.surface_mut(overlay.id) else {
        *slot = None;
        return;
    };
    if frame != overlay.frame {
        if !model::copy_frame(ATLAS, frame, &mut surface.pixels) {
            return;
        }
        surface.invalidate(Rect::new(0, 0, model::WIDTH as i32, model::HEIGHT as i32));
        overlay.frame = frame;
    }
    if x != overlay.x {
        surface.move_to(x, overlay.y);
        overlay.x = x;
    }
    let _ = compositor.frame();
}

fn start_patrol() -> Result<(), &'static str> {
    show()?;
    let Some(overlay) = state().as_mut() else {
        return Err("pet surface unavailable");
    };
    let now = now_ms();
    let patrol = Patrol::new(now, overlay.x, INSET.min(overlay.home_x), overlay.home_x)
        .ok_or("screen is too narrow to patrol")?;
    overlay.patrol = Some(patrol);
    overlay.next_update = now;
    tick();
    Ok(())
}

fn stop_motion() -> bool {
    let Some(overlay) = state().as_mut() else {
        return false;
    };
    let now = now_ms();
    overlay.patrol = None;
    overlay.player = Player::new(now, platform::cursor().unwrap_or_default());
    overlay.next_update = now;
    tick();
    true
}

pub fn command(args: &[&str]) {
    match args {
        ["help"] => crate::kprintln!("mai [on|off|status|stop|wave|jump|bow|cheer|patrol|wait|work|review|fail|run-left|run-right]"),
        [] | ["on"] => match show() {
            Ok(()) => crate::kprintln!("[mai] visible"),
            Err(reason) => crate::kprintln!("[mai] {reason}"),
        },
        ["off"] => {
            hide();
            crate::kprintln!("[mai] hidden");
        }
        ["status"] => {
            let visible = state().is_some();
            crate::kprintln!("[mai] {}", if visible { "visible" } else { "hidden" });
        }
        ["patrol"] => match start_patrol() {
            Ok(()) => crate::kprintln!("[mai] patrolling"),
            Err(reason) => crate::kprintln!("[mai] {reason}"),
        },
        ["stop"] => crate::kprintln!(
            "[mai] {}",
            if stop_motion() { "stopped" } else { "hidden" }
        ),
        [name] if Gesture::from_command(name).is_some() => {
            let gesture = Gesture::from_command(name).expect("matched command");
            if let Err(reason) = show() {
                crate::kprintln!("[mai] {reason}");
                return;
            }
            if let Some(overlay) = state().as_mut() {
                let now = now_ms();
                overlay.patrol = None;
                overlay.player.play(gesture, now);
                overlay.next_update = now;
            }
            tick();
            crate::kprintln!("[mai] playing {name}");
        }
        _ => crate::kprintln!(
            "usage: mai [on|off|status|wave|jump|bow|cheer|patrol|stop|wait|work|review|fail|run-left|run-right]"
        ),
    }
}
