//! The desktop: windows, focus, pointer and keyboard routing.
//!
//! The desktop owns every window, its title strip and its glass background.
//! What is inside a window belongs to a [`WindowApp`], except the terminal,
//! which is the kernel console. App code runs only through [`with_app`], which
//! takes the app out of its window first, so an app may call back into this
//! module without a second reference to the state being live.

use super::icons::{self, Icon};
use super::widgets;
use super::wm::{AppHost, AppKind, Axis, Direction, InputEvent, MinSize, Mode, PanelAction,
    Status, Toast, WindowId, BAR_HEIGHT, WORKSPACES};
use super::{font, platform, tokens, Compositor, Rect};
use crate::apps::{self, Key, Reply, WindowApp};
use crate::{auth_gate, terminal};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

static LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
static CORNER_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static BASE_CORNERS: AtomicU8 = AtomicU8::new(0);

/// Height of the floating title strip, in pixels.
const TITLE_STRIP: i32 = tokens::FLOAT_TITLE_HEIGHT;
/// Width of one button in the title strip.
const STRIP_BUTTON: i32 = 34;
/// Distance from the right and bottom edge that resizes a floating window.
const EDGE: i32 = 5;
/// The corner that resizes both sides.
const CORNER: i32 = 16;
/// Pointer distance from the screen edge that docks a dragged window.
const SNAP: i32 = 2;
/// How long a toast stays, in milliseconds.
const TOAST_MS: u64 = 2200;
/// How often the bar values are read again, in milliseconds.
const STATUS_MS: u64 = 250;

#[derive(Clone, Copy, PartialEq, Eq)]
enum StripButton { Close, Maximize }

#[derive(Clone, Copy)]
struct DragState {
    window: WindowId,
    start_x: i32,
    start_y: i32,
    grab_dx: i32,
    grab_dy: i32,
    moved: bool,
    title: &'static str,
}

#[derive(Clone, Copy)]
struct ResizeState {
    window: WindowId,
    origin: Rect,
    start_x: i32,
    start_y: i32,
    horizontal: bool,
    vertical: bool,
}

#[derive(Clone, Copy)]
struct SelectState {
    window: WindowId,
    anchor_row: u16,
    anchor_col: u16,
}

/// What a held left button is doing.
#[derive(Clone, Copy)]
enum Grab {
    None,
    Move(DragState),
    Resize(ResizeState),
    Select(SelectState),
    App(WindowId),
    Volume,
}

/// Everything the title strip shows; it is painted again only when this changes.
#[derive(Clone, PartialEq, Eq)]
struct StripKey {
    width: i32,
    radius: i32,
    active: bool,
    maximized: bool,
    hover: Option<StripButton>,
    title: String,
}

struct Window {
    id: WindowId,
    kind: AppKind,
    /// `None` for the terminal, and while the app itself is running.
    app: Option<Box<dyn WindowApp>>,
    dirty: bool,
    /// Size, focus and corner radius of the last paint.
    painted: Option<(i32, i32, bool, i32)>,
    strip: Option<u32>,
    strip_key: Option<StripKey>,
    /// Rectangle before the window was maximized or docked.
    restore: Option<Rect>,
}

struct Desktop {
    host: AppHost,
    terminal: WindowId,
    windows: Vec<Window>,
    power_armed: Option<PanelAction>,
    grab: Grab,
    strip_hover: Option<(WindowId, StripButton)>,
    /// Second picture for the window that paints, see `paint_window`.
    spare: Vec<u32>,
    toast: Option<(Toast, u64)>,
    notes_seen: u64,
    status_at: u64,
    /// Text the desktop types into the shell.
    typed: Vec<u8>,
}

fn content_rect(rect: Rect, floating: bool) -> Rect {
    if floating {
        Rect::new(rect.x, rect.y + TITLE_STRIP, rect.width, (rect.height - TITLE_STRIP).max(1))
    } else {
        rect
    }
}

/// Button under a position inside a title strip of the given width.
fn strip_button(kind: AppKind, width: i32, x: i32) -> Option<StripButton> {
    let from_right = width - x;
    if kind == AppKind::Terminal {
        return (from_right > 0 && from_right <= STRIP_BUTTON).then_some(StripButton::Maximize);
    }
    if from_right > 0 && from_right <= STRIP_BUTTON { Some(StripButton::Close) }
    else if from_right > 0 && from_right <= 2 * STRIP_BUTTON { Some(StripButton::Maximize) }
    else { None }
}

static mut DESKTOP: Option<Desktop> = None;

fn state() -> &'static mut Option<Desktop> {
    // SAFETY: only the shell thread enters this module.
    unsafe { &mut *core::ptr::addr_of_mut!(DESKTOP) }
}

pub fn active() -> bool { state().is_some() }

pub fn start() -> bool {
    if auth_gate::authorize(auth_gate::Scope::DesktopSurface).is_err() { return false; }
    // The desktop is the pointer owner now, so bring the PS/2 mouse up here;
    // the pre-desktop Files path is no longer the one that runs at login.
    crate::input::init_mouse();
    let settings = crate::settings::load(&mut crate::settings::FileStore);
    set_base_corners(settings.corners);
    crate::wallpaper::boot::apply(&settings);
    let Some(compositor) = platform::compositor() else { return false; };
    let Some(mut host) = AppHost::new(compositor) else { return false; };
    if host.wm.set_gaps(settings.inner_gap_px as i32, 0).is_err() { return false; }
    let Ok(terminal_id) = host.open_tiled(compositor, AppKind::Terminal,
        apps::minimum(AppKind::Terminal), None) else { return false; };
    let terminal_surface = host.app(terminal_id).unwrap().surface;
    let terminal_rect = host.wm.visible_rect(terminal_id).unwrap();
    if !terminal::platform::bind_tile(compositor, terminal_surface, terminal_rect) { return false; }
    if !platform::init_native(&mut host, compositor) {
        crate::kprintln!("[ gfx ] output     native discovery unavailable");
    }
    let mut desktop = Desktop {
        host, terminal: terminal_id, windows: Vec::new(), power_armed: None, grab: Grab::None,
        strip_hover: None, spare: Vec::new(), toast: None, notes_seen: crate::notifications::sequence(), status_at: 0,
        typed: Vec::new(),
    };
    desktop.adopt(terminal_id, AppKind::Terminal, None);
    compositor.show_cursor(true);
    if crate::gfx::virtio_gpu::has_virgl() {
        compositor.set_scene_renderer(Some(crate::gfx::virtio_gpu::render_scene));
    }
    desktop.refresh(compositor);
    *state() = Some(desktop);
    if auth_gate::authorize(auth_gate::Scope::UserFiles).is_ok() {
        open_app(AppKind::Files, None);
        focus_terminal();
    }
    true
}

impl Desktop {
    fn adopt(&mut self, id: WindowId, kind: AppKind, app: Option<Box<dyn WindowApp>>) {
        self.windows.push(Window { id, kind, app, dirty: true, painted: None, strip: None,
            strip_key: None, restore: None });
    }

    fn window(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.iter_mut().find(|window| window.id == id)
    }

    fn floating(&self, id: WindowId) -> bool {
        self.host.wm.window(id).is_some_and(|window| matches!(window.mode, Mode::Floating(_)))
    }

    /// Screen rectangle of the app area of a visible window.
    fn content(&self, id: WindowId) -> Option<Rect> {
        self.host.wm.visible_rect(id).map(|rect| content_rect(rect, self.floating(id)))
    }

    /// Lay out, paint what changed and present one frame.
    fn refresh(&mut self, compositor: &mut Compositor) {
        self.update_status(true);
        if !self.host.sync(compositor) { return; }
        if let Some(content) = self.content(self.terminal) {
            if let Some(app) = self.host.app(self.terminal) {
                terminal::platform::relayout_tile(compositor, app.surface, content, self.floating(self.terminal));
            }
        }
        for index in 0..self.windows.len() {
            self.paint_window(compositor, index);
            self.place_strip(compositor, index);
        }
        compositor.frame();
    }

    fn paint_window(&mut self, compositor: &mut Compositor, index: usize) {
        let id = self.windows[index].id;
        let floating = self.floating(id);
        let Some(content) = self.content(id) else { return; };
        let Some(entry) = self.host.app(id) else { return; };
        let focused = self.host.wm.focused() == Some(id);
        let radius = if floating { corner_setting().radius() } else { 0 };
        let window = &mut self.windows[index];
        let key = (content.width, content.height, focused, radius);
        if !window.dirty && window.painted == Some(key) { return; }
        let Some(app) = window.app.as_mut() else { return; };
        let Some(surface) = compositor.surface_mut(entry.surface) else { return; };
        // The app paints a whole picture into the spare buffer. Only the part
        // that differs from the last one is composed again.
        let count = surface.pixels.len();
        let compare = window.painted == Some(key) && {
            self.spare.clear();
            self.spare.try_reserve_exact(count).is_ok()
        };
        if compare {
            self.spare.resize(count, 0);
            core::mem::swap(&mut self.spare, &mut surface.pixels);
        } else { surface.pixels.fill(0); }
        surface.fill_round_rect_corners(Rect::new(0, 0, content.width, content.height), radius,
            super::CORNER_BOTTOM_LEFT | super::CORNER_BOTTOM_RIGHT, tokens::GLASS_TINT);
        app.paint(surface, focused);
        if compare {
            let changed = difference(&self.spare, &surface.pixels, surface.width);
            surface.invalidate(changed);
        } else { surface.invalidate_all(); }
        window.dirty = false;
        window.painted = Some(key);
    }

    /// Place and paint the title strip of a floating window. Tiled windows have
    /// no strip, so their surface stays hidden.
    fn place_strip(&mut self, compositor: &mut Compositor, index: usize) {
        let (id, kind) = (self.windows[index].id, self.windows[index].kind);
        let rect = self.host.wm.visible_rect(id).filter(|_| self.floating(id));
        let Some(rect) = rect else {
            if let Some(layer) = self.windows[index].strip.and_then(|strip| compositor.surface_mut(strip)) {
                layer.visible = false;
            }
            return;
        };
        let Some(z) = self.host.app(id).and_then(|app| compositor.surface(app.surface)).map(|surface| surface.z + 1)
            else { return; };
        let key = StripKey {
            width: rect.width,
            radius: corner_setting().radius(),
            active: self.host.wm.focused() == Some(id),
            maximized: self.windows[index].restore.is_some(),
            hover: self.strip_hover.filter(|(window, _)| *window == id).map(|(_, button)| button),
            title: match &self.windows[index].app {
                Some(app) => app.title(),
                None => String::from(kind.title()),
            },
        };
        let window = &mut self.windows[index];
        if window.strip.is_none() {
            window.strip = compositor.add_surface(rect.width, TITLE_STRIP);
            window.strip_key = None;
        }
        let Some(strip) = window.strip else { return; };
        if !compositor.resize_surface(strip, rect.width, TITLE_STRIP) { return; }
        let Some(layer) = compositor.surface_mut(strip) else { return; };
        let place = Rect::new(rect.x, rect.y, rect.width, TITLE_STRIP);
        let moved = !layer.visible || layer.clip != place || layer.x != rect.x || layer.y != rect.y || layer.z != z;
        if moved {
            layer.visible = true;
            layer.x = rect.x;
            layer.y = rect.y;
            layer.z = z;
            layer.clip = place;
            layer.opacity = super::OPAQUE;
            layer.shadow = false;
        }
        if window.strip_key.as_ref() != Some(&key) {
            let body = Rect::new(0, 0, rect.width, TITLE_STRIP);
            layer.pixels.fill(0);
            layer.fill_round_rect_corners(body, key.radius,
                super::CORNER_TOP_LEFT | super::CORNER_TOP_RIGHT,
                if key.active { 0xFF1C_1C1C } else { 0xFF10_1010 });
            layer.fill_rect(Rect::new(0, TITLE_STRIP - 1, rect.width, 1), tokens::RULE);
            if key.active {
                layer.fill_rect(Rect::new(key.radius, 0, rect.width - 2 * key.radius, 1), tokens::SECONDARY);
            }
            let ink = if key.active { tokens::PRIMARY } else { tokens::DISABLED };
            icons::draw(layer, kind.icon(), 12, 6, 16, ink);
            let controls = if kind == AppKind::Terminal { STRIP_BUTTON } else { 2 * STRIP_BUTTON };
            widgets::line(layer, font::small(), Rect::new(36, 0, rect.width - 44 - controls, TITLE_STRIP),
                &key.title, ink);
            for (button, icon) in [(StripButton::Close, Icon::Close),
                (StripButton::Maximize, if key.maximized { Icon::Restore } else { Icon::Maximize })] {
                let slot = match (button, kind) {
                    (StripButton::Close, AppKind::Terminal) => continue,
                    (StripButton::Maximize, AppKind::Terminal) | (StripButton::Close, _) => 1,
                    _ => 2,
                };
                let cell = Rect::new(rect.width - slot * STRIP_BUTTON + 5, 2, 24, 24);
                let hover = key.hover == Some(button);
                if hover {
                    layer.fill_round_rect(cell, 12,
                        if button == StripButton::Close { tokens::PRIMARY } else { tokens::CARD_HIGH });
                }
                icons::centred(layer, icon, cell, 14,
                    if hover && button == StripButton::Close { tokens::BASE } else { ink });
            }
            window.strip_key = Some(key);
            layer.invalidate_all();
        } else if moved {
            layer.invalidate_all();
        }
    }

    /// Read the live values of the bar. `force` ignores the read interval.
    fn update_status(&mut self, force: bool) {
        let now = crate::net::now_ms();
        if !force && now < self.status_at { return; }
        self.status_at = now + STATUS_MS;
        let (clock, date) = match apps::local_time() {
            Some(time) => (format!("{:02}:{:02}", time.hour, time.minute),
                format!("{} {} {}", apps::weekday_name(&time), time.day, apps::month_name(time.month))),
            None => (String::from("--:--"), String::new()),
        };
        let minutes = crate::interrupts::ticks() / crate::interrupts::tick_hz().max(1) as u64 / 60;
        let uptime = match (minutes / 1440, minutes / 60 % 24, minutes % 60) {
            (0, 0, minutes) => format!("Up {} min", minutes),
            (0, hours, minutes) => format!("Up {} h {} min", hours, minutes),
            (days, hours, _) => format!("Up {} d {} h", days, hours),
        };
        let title = self.host.wm.focused()
            .and_then(|id| self.windows.iter().find(|window| window.id == id))
            .map_or(String::new(), |window| match &window.app {
                Some(app) => app.title(),
                None => String::from(window.kind.title()),
            });
        let link = crate::net::link();
        self.host.ui.set_status(Status {
            clock, date, title, uptime,
            user: String::from(crate::users::shell_account().name()),
            layout: crate::keymap::current().label(),
            profile: crate::profile::current().name(),
            volume: crate::audio::volume(),
            muted: crate::audio::muted(),
            notifications: crate::notifications::enabled(),
            notes: crate::notifications::recent(),
            link,
            address: if link { crate::net::ip_text(crate::net::configuration().address) } else { String::new() },
        });
        self.host.ui.set_power_armed(self.power_armed);
        self.host.ui.set_popup_radius(if corner_setting() == crate::settings::Corners::Square { 0 }
            else { tokens::POPUP_RADIUS });
        let sequence = crate::notifications::sequence();
        if sequence != self.notes_seen {
            self.notes_seen = sequence;
            if let Some(note) = crate::notifications::recent()[0] { self.show_toast(Toast::Message(note)); }
        }
        if self.toast.is_some_and(|(_, until)| now >= until) { self.toast = None; }
        self.host.ui.set_toast(self.toast.map(|(toast, _)| toast));
    }

    fn show_toast(&mut self, toast: Toast) {
        self.toast = Some((toast, crate::net::now_ms() + TOAST_MS));
    }

    fn close(&mut self, compositor: &mut Compositor, id: WindowId) {
        if id == self.terminal {
            crate::notifications::post("The terminal stays open");
            self.refresh(compositor);
            return;
        }
        if let Some(app) = self.window(id).and_then(|window| window.app.as_mut()) {
            if !app.may_close() {
                if let Some(window) = self.window(id) { window.dirty = true; }
                self.refresh(compositor);
                return;
            }
        }
        if self.host.close(compositor, id).is_ok() {
            if let Some(index) = self.windows.iter().position(|window| window.id == id) {
                let window = self.windows.remove(index);
                if let Some(strip) = window.strip { compositor.remove_surface(strip); }
            }
            self.grab = Grab::None;
            self.strip_hover = None;
            self.refresh(compositor);
        }
    }

    /// Bring a window to the front, on its own workspace.
    fn focus(&mut self, compositor: &mut Compositor, id: WindowId) {
        if let Some(window) = self.host.wm.window(id) {
            if let Some(output) = self.host.wm.window_output(id) { let _ = self.host.wm.set_active_output(output); }
            if window.workspace != self.host.wm.active_workspace() {
                let _ = self.host.switch_workspace(compositor, window.workspace);
            }
            let _ = self.host.wm.focus(id);
        }
    }

    /// Dock a floating window to a rectangle, or put it back.
    fn dock(&mut self, id: WindowId, target: Option<Rect>) {
        let Some(Mode::Floating(current)) = self.host.wm.window(id).map(|window| window.mode) else { return; };
        let Some(window) = self.windows.iter_mut().find(|window| window.id == id) else { return; };
        match target {
            Some(target) => {
                let restore = window.restore.unwrap_or(current);
                if self.host.wm.move_float(id, target).is_ok() { window.restore = Some(restore); }
            }
            None => if let Some(rect) = window.restore.take() { let _ = self.host.wm.move_float(id, rect); },
        }
    }

    fn toggle_maximize(&mut self, id: WindowId) {
        if !self.floating(id) {
            self.float(id);
            return;
        }
        let restored = self.windows.iter().any(|window| window.id == id && window.restore.is_some());
        let target = if restored { None } else { Some(self.host.wm.work_area()) };
        self.dock(id, target);
    }

    /// Switch a window between tiled and floating, at a size that suits it.
    fn float(&mut self, id: WindowId) -> bool {
        if self.host.wm.toggle_float(id).is_err() { return false; }
        let work = self.host.wm.work_area();
        if let Some(window) = self.window(id) {
            window.restore = None;
            let kind = window.kind;
            if self.floating(id) {
                let (width, height) = apps::float_size(kind).unwrap_or((960, 640));
                let _ = self.host.wm.move_float(id, centred(work, width, height + TITLE_STRIP));
            }
        }
        true
    }
}

/// A centred rectangle of at most the wanted size inside the work area.
fn centred(work: Rect, width: i32, height: i32) -> Rect {
    let width = width.min(work.width - 24);
    let height = height.min(work.height - 24);
    Rect::new(work.x + (work.width - width) / 2, work.y + (work.height - height) / 2, width, height)
}

/// Run app code and act on its answer. Returns false when the app did nothing.
/// The smallest rectangle that holds every pixel two pictures differ in.
fn difference(old: &[u32], new: &[u32], width: i32) -> Rect {
    let stride = width.max(1) as usize;
    let mut area = Rect::EMPTY;
    for (y, (before, after)) in old.chunks_exact(stride).zip(new.chunks_exact(stride)).enumerate() {
        if before == after { continue; }
        let first = before.iter().zip(after).position(|(a, b)| a != b).unwrap_or(0);
        let last = before.iter().zip(after).rposition(|(a, b)| a != b).unwrap_or(stride - 1);
        area = area.union(&Rect::new(first as i32, y as i32, (last - first + 1) as i32, 1));
    }
    area
}

fn with_app(id: WindowId, run: impl FnOnce(&mut dyn WindowApp) -> Reply) -> bool {
    let Some(mut app) = state().as_mut().and_then(|desktop| desktop.window(id)?.app.take()) else { return false; };
    let reply = run(&mut *app);
    // The app may have closed the session or its own window meanwhile.
    let Some(desktop) = state().as_mut() else { return true; };
    let Some(window) = desktop.window(id) else { return true; };
    window.app = Some(app);
    match reply {
        Reply::Idle => return false,
        Reply::Redraw => {
            window.dirty = true;
            if let Some(compositor) = platform::compositor() {
                if let Some(index) = desktop.windows.iter().position(|window| window.id == id) {
                    desktop.paint_window(compositor, index);
                    desktop.place_strip(compositor, index);
                    compositor.frame();
                }
            }
        }
        Reply::Close => if let Some(compositor) = platform::compositor() { desktop.close(compositor, id); },
        Reply::Open(kind, path) => { open_app(kind, path); }
    }
    true
}

/// Open an app or, without a path, bring its window to the front.
///
/// For the terminal `path` is a command line that is typed into the shell.
pub fn open_app(kind: AppKind, path: Option<String>) -> bool {
    let needs_files = matches!(kind, AppKind::Files | AppKind::Editor | AppKind::Viewer | AppKind::Paint | AppKind::Browser);
    if needs_files && auth_gate::authorize(auth_gate::Scope::UserFiles).is_err() { return false; }
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    desktop.host.ui.close_panel();
    let existing = desktop.windows.iter().find(|window| window.kind == kind).map(|window| window.id);
    if kind == AppKind::Terminal || path.is_none() {
        if let Some(id) = existing {
            desktop.focus(compositor, id);
            if let Some(command) = path {
                // Ctrl+U first: whatever was half typed is not part of the command.
                desktop.typed.push(0x15);
                desktop.typed.extend(command.bytes());
                desktop.typed.push(b'\r');
            }
            desktop.refresh(compositor);
            return true;
        }
    }
    if let (AppKind::Browser, Some(id)) = (kind, existing) {
        // One window holds every page; an address opens another tab.
        crate::browser::service::send(crate::browser::service::Order::NewTab { private: false, address: path });
        desktop.focus(compositor, id);
        desktop.refresh(compositor);
        return true;
    }
    let Some(app) = apps::create(kind, path) else { return false; };
    let Some(desktop) = state().as_mut() else { return false; };
    let minimum = apps::minimum(kind);
    let work = desktop.host.wm.work_area();
    let opened = match apps::float_size(kind) {
        None => desktop.host.open_tiled(compositor, kind, minimum, None)
            .or_else(|_| desktop.host.open_float(compositor, kind, centred(work, 960, 640), minimum)),
        Some((width, height)) => {
            // Step each new window down and right, so none hides another.
            let step = (desktop.windows.len() as i32 % 6) * 28;
            let rect = centred(work, width, height + TITLE_STRIP);
            let rect = Rect::new((rect.x + step - 56).max(work.x), (rect.y + step - 56).max(work.y), rect.width, rect.height);
            desktop.host.open_float(compositor, kind, rect, minimum)
        }
    };
    match opened {
        Ok(id) => desktop.adopt(id, kind, Some(app)),
        Err(error) => {
            crate::kprintln!("[desktop] open     {} refused: {:?}", kind.title(), error);
            crate::notifications::post("No room for another window");
        }
    }
    desktop.refresh(compositor);
    opened.is_ok()
}

fn focus_terminal() {
    let (Some(desktop), Some(compositor)) = (state().as_mut(), platform::compositor()) else { return; };
    desktop.focus(compositor, desktop.terminal);
    desktop.refresh(compositor);
}

/// Next byte the desktop typed into the shell.
pub fn take_typed() -> Option<u8> {
    let desktop = state().as_mut()?;
    if desktop.typed.is_empty() { None } else { Some(desktop.typed.remove(0)) }
}

/// Route one keyboard byte to the open popup or the visible focused app.
pub fn route_key(byte: u8) -> Option<u8> {
    let Some(desktop) = state().as_mut() else { return Some(byte); };
    let Some(compositor) = platform::compositor() else { return None; };
    if desktop.host.ui.start_open() {
        let Some(key) = apps::decode_key(byte) else { return None; };
        match key {
            Key::Escape => desktop.host.ui.close_panel(),
            Key::Enter => {
                if let Some(kind) = desktop.host.ui.selected_app() { open_app(kind, None); }
                return None;
            }
            Key::Up => desktop.host.ui.move_selection(0, -1),
            Key::Down => desktop.host.ui.move_selection(0, 1),
            Key::Left => desktop.host.ui.move_selection(-1, 0),
            Key::Right | Key::Tab => desktop.host.ui.move_selection(1, 0),
            Key::Backspace => desktop.host.ui.search_backspace(),
            Key::Char(byte) => desktop.host.ui.search(byte),
            _ => {}
        }
        desktop.refresh(compositor);
        return None;
    }
    // The open quick-settings panel owns its volume keys: M mutes, + and -
    // step the level, 0..9 jump to tens of percent, Escape closes the panel.
    if desktop.host.ui.panel_open() || desktop.host.ui.context_open() {
        let mut handled = true;
        match byte {
            0x1B => match apps::decode_key(byte) {
                Some(Key::Escape) => desktop.host.ui.close_panel(),
                Some(Key::Up | Key::Right) => { change_volume(5); }
                Some(Key::Down | Key::Left) => { change_volume(-5); }
                _ => {}
            },
            b'm' | b'M' => { toggle_mute(); }
            b'+' | b'=' => { change_volume(5); }
            b'-' | b'_' => { change_volume(-5); }
            b'0'..=b'9' => { change_volume_to((byte - b'0') * 10); }
            _ => handled = false,
        }
        if handled {
            desktop.refresh(compositor);
            return None;
        }
    }
    let Some(owner) = desktop.host.route(compositor, InputEvent::Key).ok().flatten() else {
        // Serial is the host console, not a keyboard on a hidden window: it
        // still reaches the shell when the active output has no focused app.
        return if crate::input::from_serial() { Some(byte) } else { None };
    };
    if owner.kind == AppKind::Terminal { return Some(byte); }
    if let Some(key) = apps::decode_key(byte) { with_app(owner.id, |app| app.key(key)); }
    None
}

/// One left-button press, with double-click state from the input layer.
pub fn pointer_press(x: i32, y: i32, double_click: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    desktop.grab = Grab::None;
    if let Some(action) = desktop.host.ui.action_at(x, y) {
        crate::kprintln!("[mouse] action     {:?} at {},{} | panel / menu", action, x, y);
        if matches!(action, PanelAction::VolumeSet(_)) { desktop.grab = Grab::Volume; }
        handle_panel_action(action);
        return true;
    }
    if desktop.host.wm.outputs().iter().any(|output| output.rect.contains(x, y)
        && y < output.rect.y + BAR_HEIGHT) {
        return true;
    }
    let previous_focus = desktop.host.wm.focused();
    let owner = desktop.host.route(compositor, InputEvent::PointerPress { x, y }).ok().flatten();
    let Some(app) = owner else {
        if double_click {
            crate::kprintln!("[mouse] double     desktop at {},{} | desktop", x, y);
        }
        desktop.refresh(compositor);
        return true;
    };
    if previous_focus != Some(app.id) {
        crate::kprintln!("[mouse] focus      {:?} at {},{} | window focused", app.kind, x, y);
        desktop.refresh(compositor);
    }
    let Some(rect) = desktop.host.wm.visible_rect(app.id) else { return true; };
    let floating = desktop.floating(app.id);
    let in_title = y < rect.y + TITLE_STRIP;
    if floating {
        if in_title {
            if let Some(button) = strip_button(app.kind, rect.width, x - rect.x) {
                match button {
                    StripButton::Close => desktop.close(compositor, app.id),
                    StripButton::Maximize => {
                        desktop.toggle_maximize(app.id);
                        desktop.refresh(compositor);
                    }
                }
                return true;
            }
        } else {
            let corner = x >= rect.right() - CORNER && y >= rect.bottom() - CORNER;
            let (horizontal, vertical) = (corner || x >= rect.right() - EDGE, corner || y >= rect.bottom() - EDGE);
            if horizontal || vertical {
                desktop.grab = Grab::Resize(ResizeState { window: app.id, origin: rect, start_x: x, start_y: y,
                    horizontal, vertical });
                return true;
            }
        }
    }
    if !in_title || !floating {
        if app.kind == AppKind::Terminal {
            if double_click {
                crate::kprintln!("[mouse] double     {:?} at {},{} | terminal", app.kind, x, y);
            }
            if !in_title {
                if let Some(select) = start_selection(app.id, content_rect(rect, floating), x, y) {
                    desktop.grab = Grab::Select(select);
                }
                return true;
            }
        } else {
            let content = content_rect(rect, floating);
            desktop.grab = Grab::App(app.id);
            let used = with_app(app.id, |app| app.press(x - content.x, y - content.y, double_click));
            // A tiled window has no title strip: its top edge moves it, where
            // the app has nothing to click.
            if used || !in_title { return true; }
        }
    }
    let Some(desktop) = state().as_mut() else { return true; };
    if double_click {
        crate::kprintln!("[mouse] double     {:?} at {},{} | title bar {}",
            app.kind, x, y, if floating { "maximize" } else { "restore" });
        desktop.grab = Grab::None;
        desktop.toggle_maximize(app.id);
        desktop.refresh(compositor);
        return true;
    }
    desktop.grab = Grab::Move(DragState {
        window: app.id, start_x: x, start_y: y, grab_dx: x - rect.x, grab_dy: y - rect.y,
        moved: false, title: app.kind.title(),
    });
    true
}

fn terminal_cell(content: Rect, x: i32, y: i32) -> Option<(u16, u16)> {
    let term = terminal::platform::terminal()?;
    let pad = tokens::TERMINAL_PADDING;
    Some((((y - content.y - pad) / font::MONO_HEIGHT).clamp(0, term.rows() as i32 - 1) as u16,
        ((x - content.x - pad) / font::MONO_WIDTH).clamp(0, term.columns() as i32 - 1) as u16))
}

fn start_selection(window: WindowId, content: Rect, x: i32, y: i32) -> Option<SelectState> {
    let (anchor_row, anchor_col) = terminal_cell(content, x, y)?;
    let term = terminal::platform::terminal()?;
    if term.selection().is_some() {
        term.select(None);
        term.take_damage();
        terminal::platform::redraw_tile();
    }
    Some(SelectState { window, anchor_row, anchor_col })
}

/// Pointer moved with no button held: hover the bar, popups and title strips.
pub fn pointer_move(x: i32, y: i32) {
    let (Some(desktop), Some(compositor)) = (state().as_mut(), platform::compositor()) else { return; };
    let popup = desktop.host.ui.panel_open() || desktop.host.ui.start_open() || desktop.host.ui.context_open();
    let changed = desktop.host.ui.set_hover(x, y);
    let hover = if popup { None } else {
        desktop.host.wm.layout().ok().and_then(|layout| layout.hit(x, y)).and_then(|id| {
            let rect = desktop.host.wm.visible_rect(id)?;
            if !desktop.floating(id) || y >= rect.y + TITLE_STRIP { return None; }
            let kind = desktop.host.app(id)?.kind;
            strip_button(kind, rect.width, x - rect.x).map(|button| (id, button))
        })
    };
    let strip_changed = hover != desktop.strip_hover;
    if strip_changed {
        desktop.strip_hover = hover;
        for index in 0..desktop.windows.len() { desktop.place_strip(compositor, index); }
    }
    if changed { desktop.host.ui.paint(&desktop.host.wm, compositor); }
    if changed || strip_changed { compositor.frame(); }
    if popup { return; }
    let below = desktop.host.wm.layout().ok().and_then(|layout| layout.hit(x, y)).filter(|id| *id != desktop.terminal);
    if let Some((id, content)) = below.and_then(|id| Some((id, desktop.content(id)?))) {
        if content.contains(x, y) { with_app(id, |app| app.hover(x - content.x, y - content.y)); }
    }
}

/// Left button held while the pointer moves.
pub fn pointer_drag(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    match desktop.grab {
        Grab::None => false,
        Grab::Volume => {
            let level = desktop.host.ui.slider_at(x);
            if crate::audio::volume() != Some(level) {
                change_volume_to(level);
                desktop.refresh(compositor);
            }
            true
        }
        Grab::App(id) => {
            let Some(content) = desktop.content(id) else { return false; };
            with_app(id, |app| app.drag(x - content.x, y - content.y));
            true
        }
        Grab::Resize(grab) => {
            let width = if grab.horizontal { grab.origin.width + x - grab.start_x } else { grab.origin.width };
            let height = if grab.vertical { grab.origin.height + y - grab.start_y } else { grab.origin.height };
            let work = desktop.host.wm.work_area();
            let minimum = desktop.host.wm.window(grab.window).map_or(MinSize::new(240, 160), |window| window.minimum);
            let target = Rect::new(grab.origin.x, grab.origin.y,
                width.max(minimum.width).min(work.right() - grab.origin.x),
                height.max(minimum.height).min(work.bottom() - grab.origin.y));
            if desktop.host.wm.visible_rect(grab.window) != Some(target)
                && desktop.host.wm.move_float(grab.window, target).is_ok() {
                if let Some(window) = desktop.window(grab.window) { window.restore = None; }
                desktop.refresh(compositor);
            }
            true
        }
        Grab::Select(select) => {
            let Some(content) = desktop.content(select.window) else { return false; };
            let Some((_, col)) = terminal_cell(content, x, y) else { return false; };
            let Some(term) = terminal::platform::terminal() else { return false; };
            let selection = Some(terminal::Selection { row: select.anchor_row,
                start: select.anchor_col.min(col), end: select.anchor_col.max(col).saturating_add(1) });
            if term.selection() != selection {
                term.select(selection);
                term.take_damage();
                terminal::platform::redraw_tile();
            }
            true
        }
        Grab::Move(drag) => { desktop.drag_window(compositor, drag, x, y); true }
    }
}

impl Desktop {
    fn drag_window(&mut self, compositor: &mut Compositor, mut drag: DragState, x: i32, y: i32) {
        if !drag.moved {
            if (x - drag.start_x).abs().max((y - drag.start_y).abs()) < 3 { return; }
            if !self.floating(drag.window) {
                if self.host.wm.toggle_float(drag.window).is_err() { return; }
            } else if self.windows.iter().any(|window| window.id == drag.window && window.restore.is_some()) {
                // A docked window gets its old size back under the pointer.
                self.dock(drag.window, None);
                if let Some(rect) = self.host.wm.visible_rect(drag.window) {
                    drag.grab_dx = drag.grab_dx.min(rect.width / 2);
                }
            }
            drag.moved = true;
            self.grab = Grab::Move(drag);
            crate::kprintln!("[mouse] drag       start {} at {},{} | floating", drag.title, x, y);
        }
        let Some(rect) = self.host.wm.visible_rect(drag.window) else { return; };
        let target = Rect::new(x - drag.grab_dx, y - drag.grab_dy, rect.width, rect.height);
        if self.host.wm.move_float(drag.window, target).is_ok() { self.refresh(compositor); }
    }
}

/// Left button released: drop or dock a dragged window, or end a selection.
pub fn pointer_release(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let grab = core::mem::replace(&mut desktop.grab, Grab::None);
    match grab {
        Grab::App(id) => { with_app(id, |app| app.release()); true }
        Grab::Select(_) => {
            let Some(current) = terminal::platform::terminal().and_then(|term| term.selection()) else { return false; };
            crate::kprintln!("[mouse] select     Terminal at {},{} | row {} cols {}..{}",
                x, y, current.row, current.start, current.end);
            true
        }
        Grab::Move(drag) if drag.moved => {
            let work = desktop.host.wm.work_area();
            let half = work.width / 2;
            let target = if y < work.y { Some(work) }
                else if x <= work.x + SNAP { Some(Rect::new(work.x, work.y, half, work.height)) }
                else if x >= work.right() - 1 - SNAP { Some(Rect::new(work.x + half, work.y, work.width - half, work.height)) }
                else { None };
            if target.is_some() {
                desktop.dock(drag.window, target);
                if let Some(compositor) = platform::compositor() { desktop.refresh(compositor); }
            }
            if let Some(rect) = desktop.host.wm.visible_rect(drag.window) {
                crate::kprintln!("[mouse] drag       drop {} at {},{} | window {},{}", drag.title, x, y, rect.x, rect.y);
            }
            true
        }
        Grab::Resize(_) | Grab::Volume => true,
        _ => false,
    }
}

/// Wheel over the desktop: bar switches workspace, the open quick panel steps
/// the volume, and every window scrolls its own content.
pub fn wheel(delta: i32, x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if y < desktop.host.wm.output().y + BAR_HEIGHT {
        let current = desktop.host.wm.active_workspace();
        let next = if delta < 0 { (current + 1).min(WORKSPACES as u8) } else { current.saturating_sub(1).max(1) };
        if next != current {
            let _ = desktop.host.switch_workspace(compositor, next);
            desktop.refresh(compositor);
        }
        crate::kprintln!("[mouse] wheel      bar at {},{} | delta {} | workspace {}",
            x, y, delta, desktop.host.wm.active_workspace());
        return true;
    }
    if desktop.host.ui.panel_open() {
        if let Some(next) = change_volume(if delta > 0 { 5 } else { -5 }) {
            crate::kprintln!("[mouse] wheel      panel at {},{} | delta {} | volume {}", x, y, delta, next);
        }
        desktop.refresh(compositor);
        return true;
    }
    if desktop.host.ui.start_open() {
        desktop.host.ui.move_selection(0, if delta > 0 { -1 } else { 1 });
        desktop.refresh(compositor);
        return true;
    }
    let hit = desktop.host.wm.layout().ok().and_then(|layout| layout.hit(x, y));
    if let Some(id) = hit {
        if id == desktop.terminal {
            let moved = terminal::platform::scroll_wheel(delta * 3);
            crate::kprintln!("[mouse] wheel      Terminal at {},{} | delta {} | scrollback {}",
                x, y, delta, if moved { "moved" } else { "at end" });
        } else {
            let Some(content) = desktop.content(id) else { return true; };
            with_app(id, |app| app.wheel_at(x - content.x, y - content.y, delta));
        }
        return true;
    }
    false
}

fn change_volume(delta: i32) -> Option<u8> {
    let current = crate::audio::volume()?;
    change_volume_to((current as i32 + delta).clamp(0, 100) as u8)
}

fn change_volume_to(percent: u8) -> Option<u8> {
    let percent = percent.min(100);
    match crate::audio::set_volume(percent) {
        Ok(applied) => {
            if let Some(desktop) = state().as_mut() {
                desktop.show_toast(Toast::Volume(applied, crate::audio::muted()));
            }
            Some(applied)
        }
        Err(error) => {
            crate::kprintln!("[audio] volume     {}% | error: {}", percent, error);
            None
        }
    }
}

fn toggle_mute() -> bool {
    match crate::audio::toggle_muted() {
        Ok(muted) => {
            if let Some(desktop) = state().as_mut() {
                desktop.show_toast(Toast::Volume(crate::audio::volume().unwrap_or(0), muted));
            }
            crate::kprintln!("[audio] mute       {} | ok", if muted { "on" } else { "off" });
            true
        }
        Err(error) => {
            crate::kprintln!("[audio] mute       error: {}", error);
            false
        }
    }
}

/// Save and show the next wallpaper that needs no further input.
fn next_wallpaper() {
    let mut store = crate::settings::FileStore;
    let mut settings = crate::settings::load(&mut store);
    settings.wallpaper = settings.wallpaper.next();
    if settings.wallpaper == crate::settings::Wallpaper::Image && settings.image_path.as_str().is_empty() {
        settings.wallpaper = settings.wallpaper.next();
    }
    crate::settings::save(&settings, &mut store);
    crate::kprintln!("[desktop] wallpaper {}", crate::wallpaper::boot::apply(&settings));
    crate::notifications::post("Wallpaper changed");
}

fn handle_panel_action(action: PanelAction) {
    let (Some(desktop), Some(compositor)) = (state().as_mut(), platform::compositor()) else { return; };
    let armed = desktop.power_armed.take();
    match action {
        PanelAction::Toggle => desktop.host.ui.toggle_panel(),
        PanelAction::ToggleStart => desktop.host.ui.toggle_start(),
        PanelAction::Dismiss => desktop.host.ui.close_panel(),
        PanelAction::Nothing => {}
        PanelAction::Workspace(number) => {
            desktop.host.ui.close_panel();
            let _ = desktop.host.switch_workspace(compositor, number);
        }
        PanelAction::Open(kind) => {
            desktop.host.ui.close_panel();
            open_app(kind, None);
            return;
        }
        PanelAction::CloseWindow => {
            desktop.host.ui.close_panel();
            if let Some(id) = desktop.host.wm.focused() { desktop.close(compositor, id); }
        }
        PanelAction::ToggleFloat => {
            desktop.host.ui.close_panel();
            if let Some(id) = desktop.host.wm.focused() { desktop.float(id); }
        }
        PanelAction::NextWallpaper => {
            desktop.host.ui.close_panel();
            next_wallpaper();
        }
        PanelAction::Profile => {
            let all = crate::profile::Profile::ALL;
            let index = all.iter().position(|item| *item == crate::profile::current()).unwrap_or(0);
            crate::profile::apply(all[(index + 1) % all.len()]);
        }
        PanelAction::VolumeSet(percent) => { change_volume_to(percent); }
        PanelAction::VolumeMute => { toggle_mute(); }
        PanelAction::Notifications => crate::notifications::set_enabled(!crate::notifications::enabled()),
        PanelAction::ClearNotes => crate::notifications::clear(),
        PanelAction::Shutdown | PanelAction::Reboot => {
            if armed == Some(action) {
                if action == PanelAction::Shutdown {
                    crate::syscall::request_init_shutdown();
                    let mut waited = 0;
                    while !crate::syscall::init_shutdown_done() && waited < 4000 {
                        crate::sched::sleep_ms(50); waited += 50;
                    }
                    crate::power::init();
                    crate::power::shutdown();
                } else {
                    crate::power::init();
                    crate::power::reboot();
                }
            }
            desktop.power_armed = Some(action);
        }
        PanelAction::Logout => {
            LOGOUT_REQUESTED.store(true, Ordering::Release);
            desktop.host.ui.close_panel();
        }
    }
    desktop.refresh(compositor);
}

/// Right-click: act on an open menu, let the app under the pointer answer, or
/// open the desktop context menu.
pub fn context_click(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if desktop.host.ui.panel_open() || desktop.host.ui.start_open() || desktop.host.ui.context_open() {
        if let Some(action) = desktop.host.ui.action_at(x, y) {
            crate::kprintln!("[mouse] action     {:?} at {},{} | panel / menu", action, x, y);
            handle_panel_action(action);
            return true;
        }
    }
    if y < desktop.host.wm.output().y + BAR_HEIGHT {
        desktop.host.ui.close_panel();
        desktop.refresh(compositor);
        return true;
    }
    if let Ok(Some(owner)) = desktop.host.route(compositor, InputEvent::PointerPress { x, y }) {
        desktop.refresh(compositor);
        if let Some(content) = desktop.content(owner.id).filter(|content| content.contains(x, y)) {
            let mut answered = false;
            with_app(owner.id, |app| match app.alternate(x - content.x, y - content.y) {
                Some(reply) => { answered = true; reply }
                None => Reply::Idle,
            });
            if answered { return true; }
        }
    }
    let Some(desktop) = state().as_mut() else { return true; };
    desktop.host.ui.open_context(x, y);
    crate::kprintln!("[mouse] menu       context at {},{}", x, y);
    desktop.refresh(compositor);
    true
}

/// Periodic work of the input loop: clock, toasts and animated apps.
pub fn tick() {
    let Some(desktop) = state().as_mut() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    desktop.update_status(false);
    desktop.host.ui.paint(&desktop.host.wm, compositor);
    compositor.frame();
    let now = crate::net::now_ms();
    let mut index = 0;
    while let Some(desktop) = state().as_mut() {
        let Some(id) = desktop.windows.get(index).map(|window| window.id) else { break; };
        index += 1;
        if desktop.host.wm.visible_rect(id).is_some() { with_app(id, |app| app.tick(now)); }
    }
}

pub fn take_logout_request() -> bool { LOGOUT_REQUESTED.swap(false, Ordering::AcqRel) }
pub fn logout_pending() -> bool { LOGOUT_REQUESTED.load(Ordering::Acquire) }

pub fn stop() {
    let Some(desktop) = state().take() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    terminal::platform::unbind(compositor);
    CORNER_OVERRIDE.store(0, Ordering::Release);
    BASE_CORNERS.store(0, Ordering::Release);
    for strip in desktop.windows.iter().filter_map(|window| window.strip) { compositor.remove_surface(strip); }
    for app in desktop.host.apps() { compositor.remove_surface(app.surface); }
    desktop.host.ui.remove(compositor);
    compositor.show_cursor(false);
    compositor.set_scene_renderer(None);
    compositor.invalidate_all();
    compositor.frame();
}

pub fn corner_setting() -> crate::settings::Corners {
    let override_value = CORNER_OVERRIDE.load(Ordering::Acquire);
    let value = if override_value == 0 { BASE_CORNERS.load(Ordering::Acquire) }
        else { override_value };
    match value {
        1 => crate::settings::Corners::Rounded,
        2 => crate::settings::Corners::Square,
        _ => {
            let corners = crate::settings::load(&mut crate::settings::FileStore).corners;
            set_base_corners(corners);
            corners
        }
    }
}

pub fn set_base_corners(corners: crate::settings::Corners) {
    BASE_CORNERS.store(if corners == crate::settings::Corners::Rounded { 1 } else { 2 }, Ordering::Release);
}

pub fn set_corner_override(corners: Option<crate::settings::Corners>) {
    let value = match corners {
        Some(crate::settings::Corners::Rounded) => 1,
        Some(crate::settings::Corners::Square) => 2,
        None => 0,
    };
    CORNER_OVERRIDE.store(value, Ordering::Release);
}

pub fn terminal_floating() -> bool {
    state().as_ref().is_some_and(|desktop| desktop.host.wm.window(desktop.terminal)
        .is_some_and(|window| matches!(window.mode, Mode::Floating(_))))
}

pub fn apply_gap(gap: u8) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if desktop.host.wm.set_gaps(gap as i32, 0).is_err() { return false; }
    desktop.refresh(compositor);
    true
}

/// Paint every window again, after a change of the corners.
pub fn repaint_windows() {
    let Some(desktop) = state().as_mut() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    for window in &mut desktop.windows { window.dirty = true; }
    desktop.refresh(compositor);
}

pub fn alt_tab(backwards: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    desktop.host.focus_next(compositor, backwards);
    desktop.refresh(compositor);
    true
}

pub fn close_focused() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(id) = desktop.host.wm.focused() { desktop.close(compositor, id); }
    true
}

pub fn workspace(number: u8, move_focused: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if move_focused {
        if let Some(id) = desktop.host.wm.focused() {
            if desktop.host.wm.move_to_workspace(id, number).is_err() { return true; }
        }
    }
    if desktop.host.switch_workspace(compositor, number).is_err() { return true; }
    desktop.refresh(compositor);
    true
}

pub fn arrow(direction: Direction, resize: bool, swap: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if swap {
        if let Some(source) = desktop.host.wm.focused() {
            if let Ok(Some(target)) = desktop.host.wm.focus_direction(direction) {
                let _ = desktop.host.wm.swap_tiles(source, target);
                let _ = desktop.host.wm.focus(source);
            }
        }
    } else if resize {
        if let Some(id) = desktop.host.wm.focused() {
            let _ = desktop.host.wm.resize_divider(id, direction.axis(), direction.resize_delta());
        }
    } else {
        let _ = desktop.host.wm.focus_direction(direction);
    }
    desktop.refresh(compositor);
    true
}

/// Open or close the launcher.
pub fn toggle_launcher() -> bool {
    if !active() { return false; }
    handle_panel_action(PanelAction::ToggleStart);
    true
}

/// Maximize the focused window, or put it back.
pub fn toggle_maximize() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(id) = desktop.host.wm.focused() { desktop.toggle_maximize(id); }
    desktop.refresh(compositor);
    true
}

pub fn toggle_axis() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let axis = desktop.host.wm.workspace(desktop.host.wm.active_workspace())
        .and_then(|workspace| workspace.next_axis).unwrap_or(Axis::LeftRight);
    desktop.host.wm.set_next_axis(Some(axis.other()));
    true
}

pub fn toggle_float() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(id) = desktop.host.wm.focused() { desktop.float(id); }
    desktop.refresh(compositor);
    true
}

/// Previous or next output. The active output changes and each output keeps
/// its own focus; hotplug and this shortcut never move window contents.
pub fn cycle_output(forward: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if desktop.host.cycle_output(compositor, forward).is_some() {
        desktop.refresh(compositor);
    }
    true
}

/// Previous or next workspace on the active output, no wrap.
pub fn workspace_step(forward: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    let current = desktop.host.wm.active_workspace();
    let next = if forward {
        if current >= WORKSPACES as u8 { return true; }
        current + 1
    } else {
        if current <= 1 { return true; }
        current - 1
    };
    if desktop.host.switch_workspace(compositor, next).is_err() { return true; }
    desktop.refresh(compositor);
    true
}

/// Poll for display hotplug from the shell thread's input loop.
pub fn poll_outputs() {
    let Some(desktop) = state().as_mut() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    if platform::poll_hotplug(&mut desktop.host, compositor) {
        desktop.refresh(compositor);
    }
}

/// Program a mode on one native output, then repaint the desktop at the new
/// workspace geometry.
pub fn set_output_mode(id: u8, width: i32, height: i32)
    -> Result<(super::output::Mode, super::output::Mode, Rect), &'static str> {
    let Some(desktop) = state().as_mut() else { return Err("desktop is not running"); };
    let Some(compositor) = platform::compositor() else { return Err("no compositor"); };
    let result = platform::set_output_mode(&mut desktop.host, compositor, id, width, height)?;
    desktop.refresh(compositor);
    Ok(result)
}

pub fn active_output() -> Option<u8> {
    state().as_ref().map(|desktop| desktop.host.wm.active_output())
}

pub fn active_workspace() -> Option<u8> {
    state().as_ref().map(|desktop| desktop.host.wm.active_workspace())
}

pub fn work_rect() -> Option<Rect> {
    state().as_ref().and_then(|desktop| Some(desktop.host.wm.work_area()))
}
