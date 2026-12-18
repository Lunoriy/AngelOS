use super::{platform, Compositor, Rect};
use super::wm::{AppHost, AppKind, Axis, Direction, InputEvent, MinSize, Mode, PanelAction, WindowId, WORKSPACES};
use crate::{auth_gate, files_ui, terminal};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

static LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
static CORNER_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static BASE_CORNERS: AtomicU8 = AtomicU8::new(0);

struct Desktop {
    host: AppHost,
    terminal: WindowId,
    files: Option<(WindowId, files_ui::Session)>,
    files_rect: Option<Rect>,
    files_dirty: bool,
    power_armed: Option<PanelAction>,
}

static mut DESKTOP: Option<Desktop> = None;

fn state() -> &'static mut Option<Desktop> {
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
        MinSize::new(320, 240), None) else { return false; };
    let terminal_surface = host.app(terminal_id).unwrap().surface;
    let terminal_rect = host.wm.visible_rect(terminal_id).unwrap();
    if !terminal::platform::bind_tile(compositor, terminal_surface, terminal_rect) { return false; }
    let files = if auth_gate::authorize(auth_gate::Scope::UserFiles).is_ok() {
        host.open_tiled(compositor, AppKind::Files, MinSize::new(320, 240), Some(Axis::LeftRight))
            .ok().map(|id| (id, files_ui::Session::new()))
    } else { None };
    let _ = host.wm.focus(terminal_id);
    if !platform::init_native(&mut host, compositor) {
        crate::kprintln!("[ gfx ] output     native discovery unavailable");
    }
    let mut desktop = Desktop { host, terminal: terminal_id, files,
        files_rect: None, files_dirty: true, power_armed: None };
    compositor.show_cursor(true);
    if crate::gfx::virtio_gpu::has_virgl() {
        compositor.set_scene_renderer(Some(crate::gfx::virtio_gpu::render_scene));
    }
    desktop.refresh(compositor);
    *state() = Some(desktop);
    true
}

impl Desktop {
    fn refresh(&mut self, compositor: &mut Compositor) {
        self.update_bar();
        if !self.host.sync(compositor) { return; }
        if let Some(rect) = self.host.wm.visible_rect(self.terminal) {
            if let Some(app) = self.host.app(self.terminal) {
                let floating = self.host.wm.window(self.terminal)
                    .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
                terminal::platform::relayout_tile(compositor, app.surface, rect, floating);
            }
        }
        if let Some((id, session)) = &self.files {
            if let Some(rect) = self.host.wm.visible_rect(*id) {
                if let Some(app) = self.host.app(*id) {
                    if self.files_dirty || self.files_rect != Some(rect) {
                        if let Some(surface) = compositor.surface_mut(app.surface) {
                            session.paint(surface, rect);
                            self.files_rect = Some(rect);
                            self.files_dirty = false;
                        }
                    }
                }
            }
        }
        compositor.frame();
    }

    fn update_bar(&mut self) {
        let mut time = *b"--:--";
        if crate::clock::anchored() {
            let formatted = crate::clock::format(crate::clock::now());
            time.copy_from_slice(&formatted[11..16]);
        }
        self.host.ui.set_clock(time);
        self.host.ui.set_quick_state(crate::profile::current().short(),
            crate::audio::volume(), crate::notifications::enabled());
        self.host.ui.set_notification(crate::notifications::latest());
        self.host.ui.set_power_armed(self.power_armed);
        self.host.ui.set_popup_radius(if corner_setting() == crate::settings::Corners::Square {
            0
        } else { super::tokens::POPUP_RADIUS });
    }

    fn close_focused(&mut self, compositor: &mut Compositor) {
        let Some(id) = self.host.wm.focused() else { return; };
        if id == self.terminal { return; }
        if self.host.close(compositor, id).is_ok() {
            if self.files.as_ref().is_some_and(|(files, _)| *files == id) {
                self.files = None;
                self.files_rect = None;
            }
            self.refresh(compositor);
        }
    }
}

/// Route one keyboard byte to the visible focused app.
pub fn route_key(byte: u8) -> Option<u8> {
    let Some(desktop) = state().as_mut() else { return Some(byte); };
    let Some(compositor) = platform::compositor() else { return None; };
    let Some(owner) = desktop.host.route(compositor, InputEvent::Key).ok().flatten() else {
        // Serial is the host console, not a keyboard on a hidden window: it
        // still reaches the shell when the active output has no focused app.
        return if crate::input::from_serial() { Some(byte) } else { None };
    };
    match owner.kind {
        AppKind::Terminal => Some(byte),
        AppKind::Files => {
            if let Some((_, session)) = &mut desktop.files {
                match session.key(byte) {
                    files_ui::SessionAction::None => {},
                    files_ui::SessionAction::Redraw => {
                        desktop.files_dirty = true;
                        desktop.refresh(compositor);
                    }
                    files_ui::SessionAction::Close => desktop.close_focused(compositor),
                }
            }
            None
        }
        _ => None,
    }
}

pub fn pointer_click(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(action) = desktop.host.ui.action_at(x, y) {
        crate::kprintln!("[mouse] action     {:?} at {},{} | panel / menu", action, x, y);
        handle_panel_action(desktop, compositor, action);
        desktop.refresh(compositor);
        return true;
    }
    let owner = desktop.host.route(compositor, InputEvent::PointerPress { x, y }).ok().flatten();
    if let Some(app) = owner {
        crate::kprintln!(
            "[mouse] focus      {:?} at {},{} | window focused",
            app.kind, x, y
        );
        if app.kind == AppKind::Files {
            if let (Some((_, session)), Some(rect)) = (&mut desktop.files, desktop.host.wm.visible_rect(app.id)) {
                if let Some(surface) = compositor.surface_mut(app.surface) {
                    if session.click(surface, rect, x, y) { desktop.files_dirty = true; }
                }
            }
        }
    }
    desktop.refresh(compositor);
    true
}

fn handle_panel_action(desktop: &mut Desktop, compositor: &mut Compositor, action: PanelAction) {
    match action {
        PanelAction::Toggle => desktop.host.ui.toggle_panel(),
        PanelAction::ToggleStart => desktop.host.ui.toggle_start(),
        PanelAction::Dismiss => desktop.host.ui.close_panel(),
        PanelAction::OpenTerminal => {
            desktop.host.ui.close_panel();
            let _ = desktop.host.wm.focus(desktop.terminal);
            desktop.host.sync(compositor);
        }
        PanelAction::OpenFiles => {
            desktop.host.ui.close_panel();
            if desktop.files.is_none() {
                if let Ok(id) = desktop.host.open_tiled(compositor, AppKind::Files,
                    MinSize::new(320, 240), None) {
                    desktop.files = Some((id, files_ui::Session::new()));
                    desktop.files_dirty = true;
                }
            } else if let Some((id, _)) = &desktop.files {
                let _ = desktop.host.wm.focus(*id);
            }
            desktop.host.sync(compositor);
        }
        PanelAction::OpenSettings => {
            desktop.host.ui.close_panel();
            match crate::settings::window::open() {
                Ok(summary) => crate::kprintln!("[settings] window    closed after {} action(s)", summary.actions),
                Err(reason) => crate::kprintln!("[settings] unavailable: {}", reason),
            }
        }
        PanelAction::CloseWindow => {
            desktop.host.ui.close_panel();
            desktop.close_focused(compositor);
        }
        PanelAction::Profile => {
            let all = crate::profile::Profile::ALL;
            let index = all.iter().position(|item| *item == crate::profile::current()).unwrap_or(0);
            crate::profile::apply(all[(index + 1) % all.len()]);
            crate::notifications::post("Performance profile changed");
            desktop.host.ui.close_panel();
        }
        PanelAction::VolumeDown | PanelAction::VolumeUp => {
            if let Some(current) = crate::audio::volume() {
                let next = if action == PanelAction::VolumeDown {
                    current.saturating_sub(10)
                } else { current.saturating_add(10).min(100) };
                if crate::audio::set_volume(next).is_ok() { crate::notifications::post("Volume changed"); }
            }
        }
        PanelAction::Notifications => {
            crate::notifications::set_enabled(!crate::notifications::enabled());
        }
        PanelAction::Shutdown | PanelAction::Reboot => {
            if desktop.power_armed == Some(action) {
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
    if !matches!(action, PanelAction::Shutdown | PanelAction::Reboot) {
        desktop.power_armed = None;
    }
}

/// Right-click on the desktop: act on an open menu, otherwise open the context
/// menu at the pointer. The top bar keeps its own click handling.
pub fn context_click(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if desktop.host.ui.panel_open() || desktop.host.ui.start_open() || desktop.host.ui.context_open() {
        if let Some(action) = desktop.host.ui.action_at(x, y) {
            crate::kprintln!("[mouse] action     {:?} at {},{} | panel / menu", action, x, y);
            handle_panel_action(desktop, compositor, action);
            desktop.refresh(compositor);
            return true;
        }
    }
    let active = desktop.host.wm.output();
    if y < active.y + 32 {
        desktop.host.ui.close_panel();
        desktop.refresh(compositor);
        return true;
    }
    desktop.host.ui.open_context(x, y);
    crate::kprintln!("[mouse] menu       context at {},{}", x, y);
    desktop.refresh(compositor);
    true
}

pub fn tick() {
    let Some(desktop) = state().as_mut() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    desktop.update_bar();
    desktop.host.ui.paint(&desktop.host.wm, compositor);
    compositor.frame();
}

pub fn take_logout_request() -> bool { LOGOUT_REQUESTED.swap(false, Ordering::AcqRel) }
pub fn logout_pending() -> bool { LOGOUT_REQUESTED.load(Ordering::Acquire) }

pub fn stop() {
    let Some(desktop) = state().take() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    terminal::platform::unbind(compositor);
    CORNER_OVERRIDE.store(0, Ordering::Release);
    BASE_CORNERS.store(0, Ordering::Release);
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
    desktop.files_dirty = true;
    desktop.refresh(compositor);
    true
}

pub fn repaint_files() {
    let Some(desktop) = state().as_mut() else { return; };
    let Some(compositor) = platform::compositor() else { return; };
    desktop.files_dirty = true;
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
    desktop.close_focused(compositor);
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

pub fn open_files() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if desktop.files.is_none() {
        if let Ok(id) = desktop.host.open_tiled(compositor, AppKind::Files,
            MinSize::new(320, 240), None) {
            desktop.files = Some((id, files_ui::Session::new()));
            desktop.files_dirty = true;
        }
    } else if let Some((id, _)) = &desktop.files {
        let _ = desktop.host.wm.focus(*id);
    }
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
    if let Some(id) = desktop.host.wm.focused() {
        if desktop.host.wm.toggle_float(id).is_ok() && id == desktop.terminal {
            if desktop.host.wm.window(id).is_some_and(|window| matches!(window.mode, Mode::Floating(_))) {
                let work = desktop.host.wm.work_area();
                let margin = terminal::platform::MARGIN.min((work.width - 240) / 2)
                    .min((work.height - 160) / 2).max(0);
                let rect = Rect::new(work.x + margin, work.y + margin,
                    work.width - 2 * margin, work.height - 2 * margin);
                let _ = desktop.host.wm.move_float(id, rect);
            }
        }
    }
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
