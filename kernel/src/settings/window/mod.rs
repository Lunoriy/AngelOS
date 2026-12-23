//! ANGEL SETTINGS WINDOW — the settings window on the compositor.
//!
//! One surface, drawn from the model in `../mod.rs`: the page list on the left,
//! the rows of the chosen page on the right. The window owns the keyboard while
//! it is open, so the shell line editor is not running: arrows move, Enter acts,
//! Escape closes. Every stored action is written to `/etc/settings.conf` before
//! it is applied and re-read at the next boot.
//!
//! There is no pointer driver in the tree yet, so this window is keyboard-only.

mod keys;
mod paint;

use alloc::string::String;

use crate::gfx;
use crate::settings::{self, Action, Accent, Cursor, FileStore, ImagePath, Snapshot};

use keys::{read_key, Key};
use paint::draw;

/// Margin between the screen edge and the window, in pixels.
pub const MARGIN: i32 = 32;
/// Width of the window, capped by the screen.
pub const WINDOW_WIDTH: i32 = 620;
/// Height of the window, capped by the screen.
pub const WINDOW_HEIGHT: i32 = 640;
/// Width of the border, in pixels.
pub const BORDER: i32 = 2;
/// Height of the title bar, in pixels.
pub const TITLE_HEIGHT: i32 = 30;
/// Width of the page list on the left, in pixels.
pub const LIST_WIDTH: i32 = 150;
/// Height of one row, in pixels: a label line and a value line.
pub const ROW_HEIGHT: i32 = 42;
/// Padding inside the window, in pixels.
pub const PAD: i32 = 10;
/// Corner radius of the window, in pixels.
pub const RADIUS: i32 = 12;
/// Z-order: above tiled windows, floating windows and the desktop, below the
/// top bar, its quick-settings panel and the cursor.
pub const Z: i32 = 1000;
/// Title drawn in the title bar.
pub const TITLE: &str = "Settings";

/// How the window ended.
pub struct Summary {
    /// Number of actions that were applied while the window was open.
    pub actions: usize,
}

/// Open the settings window and run its key loop until Escape.
///
/// Returns the reason when the window cannot be shown: no compositor, a screen
/// too small for the window, or a store that cannot save. A window that shows
/// values nobody can keep would be worse than a clear refusal.
pub fn open() -> Result<Summary, &'static str> {
    if !crate::store::available() {
        return Err("the AngelData store is not available, so no setting could be saved");
    }
    let Some(compositor) = gfx::platform::compositor() else {
        return Err("no compositor: the direct console owns the screen");
    };
    let screen_width = compositor.width();
    let screen_height = compositor.height();
    let width = WINDOW_WIDTH.min(screen_width - 2 * MARGIN);
    let height = WINDOW_HEIGHT.min(screen_height - 2 * MARGIN);
    if width < 2 * BORDER + LIST_WIDTH + 120 || height < TITLE_HEIGHT + 3 * ROW_HEIGHT {
        return Err("the screen is too small for the settings window");
    }
    let x = (screen_width - width) / 2;
    let y = (screen_height - height) / 2;
    let Some(id) = compositor.add_surface(width, height) else {
        return Err("the compositor refused the window surface");
    };
    if let Some(surface) = compositor.surface_mut(id) {
        surface.x = x;
        surface.y = y;
        surface.z = Z;
        surface.opacity = gfx::OPAQUE;
    }

    let mut store = FileStore;
    let mut current = settings::load(&mut store);
    let mut cursor = Cursor::new();
    let mut note: &'static str = "arrows move, Enter acts, Escape closes";
    let mut actions = 0usize;
    draw(compositor, id, &cursor, &current, note);

    loop {
        match read_key() {
            Key::Up => {
                if cursor.up() {
                    draw(compositor, id, &cursor, &current, note);
                }
            }
            Key::Down => {
                if cursor.down() {
                    draw(compositor, id, &cursor, &current, note);
                }
            }
            Key::NextPage => {
                if cursor.next_page() {
                    draw(compositor, id, &cursor, &current, note);
                }
            }
            Key::PreviousPage => {
                if cursor.previous_page() {
                    draw(compositor, id, &cursor, &current, note);
                }
            }
            Key::Enter => {
                let control = cursor.control();
                if control.action == Action::SetImagePath {
                    note = edit_image_path(compositor, id, &cursor, &mut current, &mut store);
                    if note == "image path saved" { actions += 1; }
                    draw(compositor, id, &cursor, &current, note);
                    continue;
                }
                match cursor.activate(&mut current) {
                    Some(action) => {
                        actions += 1;
                        note = apply(action, &current, &mut store);
                    }
                    None => {
                        if let Action::Show(_) = control.action {
                            note = "this row reports a value; it has no setting";
                        }
                    }
                }
                draw(compositor, id, &cursor, &current, note);
            }
            Key::Close => break,
            Key::Other | Key::Backspace | Key::Byte(_) => {}
        }
    }

    compositor.remove_surface(id);
    compositor.invalidate_all();
    compositor.frame();
    Ok(Summary { actions })
}

fn edit_image_path(compositor: &mut gfx::Compositor, id: u32, cursor: &Cursor,
    current: &mut settings::Settings, store: &mut FileStore) -> &'static str {
    let previous = current.image_path;
    let mut bytes = alloc::vec::Vec::from(previous.as_str().as_bytes());
    loop {
        draw(compositor, id, cursor, current, "Type absolute BMP path; Enter saves, Escape cancels");
        match read_key() {
            Key::Byte(byte) if bytes.len() < 240 => bytes.push(byte),
            Key::Backspace => { bytes.pop(); },
            Key::Enter => {
                let Ok(path) = core::str::from_utf8(&bytes) else {
                    current.image_path = previous;
                    return "path is not UTF-8";
                };
                let Some(parsed) = ImagePath::parse(path) else {
                    current.image_path = previous;
                    return "path must be absolute and stay inside VFS";
                };
                current.image_path = parsed;
                if !settings::save(current, store) { current.image_path = previous; return "path could not be saved"; }
                if current.wallpaper == settings::Wallpaper::Image { crate::wallpaper::boot::apply(current); }
                return "image path saved";
            }
            Key::Close => { current.image_path = previous; return "image path unchanged"; }
            _ => {}
        }
        if let Ok(path) = core::str::from_utf8(&bytes) {
            if let Some(parsed) = ImagePath::parse(path) { current.image_path = parsed; }
        }
    }
}

/// Save and apply one action, and say in one line what happened.
pub fn apply(action: Action, current: &settings::Settings, store: &mut FileStore) -> &'static str {
    if action.persists() && !settings::save(current, store) {
        return "not saved: the store refused the write";
    }
    match action {
        Action::SetWallpaper => apply_wallpaper(current),
        Action::SetAccent => accent_note(current.accent),
        Action::SetTransparency => apply_transparency(current.transparency),
        Action::SetGap => if crate::gfx::desktop::apply_gap(current.inner_gap_px) {
            "tiling gap applied"
        } else { "gap saved; desktop has no room for this layout" },
        Action::SetCorners => {
            crate::gfx::desktop::set_base_corners(current.corners);
            crate::gfx::desktop::set_corner_override(Some(current.corners));
            crate::terminal::platform::apply_corners(current.corners);
            crate::gfx::desktop::repaint_windows();
            "window corners applied"
        }
        Action::SetGradientStart | Action::SetGradientEnd | Action::SetGradientAxis => {
            if current.wallpaper == settings::Wallpaper::Gradient { apply_wallpaper(current) }
            else { "gradient saved" }
        }
        Action::SetImagePath => "image path saved",
        Action::RenewLease => apply_renew(),
        Action::PasswordPrompt => apply_password(),
        Action::Show(_) => "nothing to apply",
    }
}

fn apply_wallpaper(current: &settings::Settings) -> &'static str {
    let note = crate::wallpaper::boot::apply(current);
    // The wallpaper frame is the whole screen, so the terminal window has to be
    // painted again on top of it, and then this window on top of that.
    crate::terminal::platform::repaint();
    note
}

fn accent_note(accent: Accent) -> &'static str {
    match accent {
        Accent::Light => "card accent: light",
        Accent::Dark => "card accent: dark",
    }
}

fn apply_transparency(percent: u8) -> &'static str {
    if crate::terminal::platform::apply_transparency(percent) {
        "terminal transparency applied"
    } else {
        "terminal window is not open; the value is saved for the next start"
    }
}

fn apply_renew() -> &'static str {
    let report = crate::net::dhcp::boot();
    if report.lease.is_some() {
        "DHCP lease renewed"
    } else {
        report.error
    }
}

fn apply_password() -> &'static str {
    crate::shell::password_prompt();
    "password prompt closed"
}

/// Read the live state once per frame. Every value here comes from a module
/// that owns it; the window keeps no copy of its own.
pub fn snapshot(current: &settings::Settings) -> Snapshot {
    let screen = crate::splash::info();
    let config = crate::net::configuration();
    let memory = crate::memmap::stats();
    let account = crate::users::shell_account();
    Snapshot {
        settings: *current,
        screen_width: screen.width,
        screen_height: screen.height,
        format_name: screen.format_name(),
        display_from_firmware: true,
        link: crate::net::link(),
        ipv4: config.address,
        prefix: config.prefix,
        gateway: config.gateway,
        dns: config.dns,
        lease_age_ms: crate::net::dhcp::lease_age_ms(),
        config_source: config.source,
        user: String::from(account.name()),
        about: settings::AboutFacts {
            version: crate::VERSION,
            build_date: crate::BUILD_DATE,
            memory_bytes: memory.usable_bytes,
            disk_bytes: disk_bytes(),
            boot_ms: crate::boot_time_ms(),
        },
    }
}

/// Size of the largest block device the kernel found, in bytes.
fn disk_bytes() -> u64 {
    for device in [crate::block::Device::Nvme, crate::block::Device::Ahci] {
        let info = crate::block::info(device);
        if info.available && info.sectors > 0 {
            return info.sectors.saturating_mul(info.sector_size as u64);
        }
    }
    0
}
