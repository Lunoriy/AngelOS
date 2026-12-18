use super::{font, platform, tokens, Compositor, Rect};
use super::wm::{AppHost, AppKind, Axis, Direction, InputEvent, MinSize, Mode, PanelAction, WindowId, WindowManager, WORKSPACES};
use crate::{auth_gate, files_ui, terminal};
use core::sync::atomic::{AtomicBool, AtomicU8, Ordering};

static LOGOUT_REQUESTED: AtomicBool = AtomicBool::new(false);
static CORNER_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static BASE_CORNERS: AtomicU8 = AtomicU8::new(0);

/// Height of the floating title strip, in pixels.
const TITLE_STRIP: i32 = tokens::FLOAT_TITLE_HEIGHT;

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
struct SelectState {
    window: WindowId,
    anchor_row: u16,
    anchor_col: u16,
}

struct Desktop {
    host: AppHost,
    terminal: WindowId,
    files: Option<(WindowId, files_ui::Session)>,
    files_rect: Option<Rect>,
    files_dirty: bool,
    power_armed: Option<PanelAction>,
    title_terminal: Option<u32>,
    title_files: Option<u32>,
    drag: Option<DragState>,
    selection: Option<SelectState>,
}

fn content_rect(rect: Rect, floating: bool) -> Rect {
    if floating {
        Rect::new(rect.x, rect.y + TITLE_STRIP, rect.width, (rect.height - TITLE_STRIP).max(1))
    } else {
        rect
    }
}

fn app_title(kind: AppKind) -> &'static str {
    match kind {
        AppKind::Terminal => "AngelOS terminal",
        AppKind::Files => "Files",
        AppKind::Editor => "Editor",
        AppKind::Settings => "Settings",
    }
}

fn create_title_surface(compositor: &mut Compositor) -> Option<u32> {
    let id = compositor.add_surface(240, TITLE_STRIP)?;
    if let Some(surface) = compositor.surface_mut(id) {
        surface.visible = false;
        surface.opacity = super::OPAQUE;
    }
    Some(id)
}

fn ensure_title_surface(compositor: &mut Compositor, slot: &mut Option<u32>) {
    if slot.is_none() {
        *slot = create_title_surface(compositor);
    }
}

fn hide_title(compositor: &mut Compositor, surface: Option<u32>) {
    if let Some(id) = surface {
        if let Some(layer) = compositor.surface_mut(id) {
            layer.visible = false;
        }
    }
}

/// Place and paint the title strip of a floating window. Tiled windows have no
/// strip, so their surface stays hidden.
fn place_title(wm: &WindowManager, compositor: &mut Compositor, surface: Option<u32>,
    id: WindowId, title: &str) {
    let Some(sid) = surface else { return; };
    let visible = wm.visible_rect(id);
    let floating = wm.window(id).is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
    let Some(rect) = visible.filter(|_| floating) else {
        hide_title(compositor, surface);
        return;
    };
    let z = wm.layout().ok()
        .and_then(|layout| layout.floats.iter().find(|float| float.id == id).map(|float| float.z as i32))
        .unwrap_or(0);
    if !compositor.resize_surface(sid, rect.width.max(1), TITLE_STRIP) {
        hide_title(compositor, surface);
        return;
    }
    let active = wm.focused() == Some(id);
    let Some(layer) = compositor.surface_mut(sid) else { return; };
    let clip = Rect::new(rect.x, rect.y, rect.width.max(1), TITLE_STRIP);
    layer.visible = true;
    layer.x = rect.x;
    layer.y = rect.y;
    layer.z = 500 + z * 2;
    layer.clip = clip;
    layer.opacity = super::OPAQUE;
    layer.shadow = false;
    layer.pixels.fill(0);
    layer.fill_rect(Rect::new(0, 0, rect.width.max(1), TITLE_STRIP), tokens::TOPBAR);
    layer.fill_rect(Rect::new(0, TITLE_STRIP - 1, rect.width.max(1), 1), tokens::RULE);
    if active {
        layer.fill_rect(Rect::new(0, 0, rect.width.max(1), 1), tokens::FOCUS);
    }
    let ink = if active { tokens::PRIMARY } else { tokens::SECONDARY };
    font::draw(layer, font::ui(), 10, (TITLE_STRIP - font::UI_LINE) / 2, title, ink);
    layer.invalidate_all();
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
    let title_terminal = create_title_surface(compositor);
    let title_files = if files.is_some() { create_title_surface(compositor) } else { None };
    let mut desktop = Desktop { host, terminal: terminal_id, files,
        files_rect: None, files_dirty: true, power_armed: None,
        title_terminal, title_files, drag: None, selection: None };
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
                let content = content_rect(rect, floating);
                terminal::platform::relayout_tile(compositor, app.surface, content, floating);
            }
        }
        place_title(&self.host.wm, compositor, self.title_terminal, self.terminal, "AngelOS terminal");
        if self.files.is_some() {
            ensure_title_surface(compositor, &mut self.title_files);
        }
        let files_id = self.files.as_ref().map(|(id, _)| *id);
        if let Some((id, session)) = &self.files {
            if let Some(rect) = self.host.wm.visible_rect(*id) {
                if let Some(app) = self.host.app(*id) {
                    let floating = self.host.wm.window(*id)
                        .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
                    let content = content_rect(rect, floating);
                    if self.files_dirty || self.files_rect != Some(content) {
                        if let Some(surface) = compositor.surface_mut(app.surface) {
                            session.paint(surface, content);
                            self.files_rect = Some(content);
                            self.files_dirty = false;
                        }
                    }
                }
            }
        }
        if let Some(id) = files_id {
            place_title(&self.host.wm, compositor, self.title_files, id, "Files");
        } else {
            hide_title(compositor, self.title_files);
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
            crate::audio::volume(), crate::audio::muted(), crate::notifications::enabled());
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
    // The open quick-settings panel owns its volume keys: M mutes, + and -
    // step the level, 0..9 jump to tens of percent, Escape closes the panel.
    if desktop.host.ui.panel_open() {
        let mut handled = true;
        match byte {
            0x1B => desktop.host.ui.close_panel(),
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
    pointer_press(x, y, false)
}

/// One left-button press, with double-click state from the input layer.
pub fn pointer_press(x: i32, y: i32, double_click: bool) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(action) = desktop.host.ui.action_at(x, y) {
        crate::kprintln!("[mouse] action     {:?} at {},{} | panel / menu", action, x, y);
        desktop.drag = None;
        desktop.selection = None;
        handle_panel_action(desktop, compositor, action);
        desktop.refresh(compositor);
        return true;
    }
    let previous_focus = desktop.host.wm.focused();
    let owner = desktop.host.route(compositor, InputEvent::PointerPress { x, y }).ok().flatten();
    if let Some(app) = owner {
        if previous_focus != Some(app.id) {
            crate::kprintln!(
                "[mouse] focus      {:?} at {},{} | window focused",
                app.kind, x, y
            );
        }
        let rect = desktop.host.wm.visible_rect(app.id);
        let floating = desktop.host.wm.window(app.id)
            .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
        let in_title = rect.is_some_and(|r| r.contains(x, y) && y < r.y + TITLE_STRIP);
        if in_title {
            if double_click {
                if desktop.host.wm.toggle_float(app.id).is_ok() {
                    desktop.drag = None;
                    desktop.selection = None;
                    crate::kprintln!(
                        "[mouse] double     {:?} at {},{} | title bar {}",
                        app.kind, x, y, if floating { "maximize" } else { "restore" }
                    );
                    desktop.refresh(compositor);
                    return true;
                }
            }
            if let Some(rect) = rect {
                desktop.selection = None;
                desktop.drag = Some(DragState {
                    window: app.id,
                    start_x: x,
                    start_y: y,
                    grab_dx: x - rect.x,
                    grab_dy: y - rect.y,
                    moved: false,
                    title: app_title(app.kind),
                });
                return true;
            }
        }
        if double_click {
            crate::kprintln!(
                "[mouse] double     {:?} at {},{} | {}",
                app.kind, x, y, if app.kind == AppKind::Terminal { "terminal" } else { "window" }
            );
        }
        if app.kind == AppKind::Files {
            if let Some(rect) = rect {
                let content = content_rect(rect, floating);
                if let Some((_, session)) = &mut desktop.files {
                    if let Some(surface) = compositor.surface_mut(app.surface) {
                        if session.click(surface, content, x, y) { desktop.files_dirty = true; }
                    }
                }
            }
        } else if app.kind == AppKind::Terminal {
            if let Some(rect) = rect {
                let content = content_rect(rect, floating);
                if content.contains(x, y) {
                    if let Some(term) = terminal::platform::terminal() {
                        let col = ((x - content.x - 8) / font::MONO_WIDTH)
                            .clamp(0, term.columns() as i32 - 1) as u16;
                        let row = ((y - content.y - 8) / font::MONO_HEIGHT)
                            .clamp(0, term.rows() as i32 - 1) as u16;
                        let had_selection = term.selection().is_some();
                        if had_selection {
                            term.select(None);
                            term.take_damage();
                            terminal::platform::redraw_tile();
                        }
                        desktop.selection = Some(SelectState {
                            window: app.id,
                            anchor_row: row,
                            anchor_col: col,
                        });
                        return true;
                    }
                }
            }
        }
    } else {
        desktop.drag = None;
        desktop.selection = None;
        if double_click {
            crate::kprintln!("[mouse] double     desktop at {},{} | desktop", x, y);
        }
    }
    desktop.refresh(compositor);
    true
}

/// Left button held while the pointer moves: drag a title bar or extend the
/// terminal text selection.
pub fn pointer_drag(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some(mut selection) = desktop.selection {
        let floating = desktop.host.wm.window(selection.window)
            .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
        let Some(rect) = desktop.host.wm.visible_rect(selection.window) else { return false; };
        let content = content_rect(rect, floating);
        if let Some(term) = terminal::platform::terminal() {
            let col = ((x - content.x - 8) / font::MONO_WIDTH)
                .clamp(0, term.columns() as i32 - 1) as u16;
            let start = selection.anchor_col.min(col);
            let end = selection.anchor_col.max(col).saturating_add(1);
            if term.selection() != Some(terminal::Selection {
                row: selection.anchor_row, start, end,
            }) {
                term.select(Some(terminal::Selection {
                    row: selection.anchor_row, start, end,
                }));
                term.take_damage();
                terminal::platform::redraw_tile();
            }
            selection.anchor_col = selection.anchor_col;
            desktop.selection = Some(selection);
            return true;
        }
        return false;
    }
    let Some(mut drag) = desktop.drag else { return false; };
    if !drag.moved {
        if (x - drag.start_x).abs().max((y - drag.start_y).abs()) < 3 {
            return true;
        }
        let tiled = desktop.host.wm.window(drag.window)
            .is_some_and(|window| window.mode == Mode::Tiled);
        if tiled && desktop.host.wm.toggle_float(drag.window).is_ok() {
            drag.moved = true;
        } else if !tiled {
            drag.moved = true;
        }
        if drag.moved {
            crate::kprintln!("[mouse] drag       start {} at {},{} | floating", drag.title, x, y);
        }
        desktop.drag = Some(drag);
    }
    if drag.moved {
        if let Some(window) = desktop.host.wm.window(drag.window) {
            if let Mode::Floating(rect) = window.mode {
                let target = Rect::new(x - drag.grab_dx, y - drag.grab_dy, rect.width, rect.height);
                if desktop.host.wm.move_float(drag.window, target).is_ok() {
                    desktop.host.sync(compositor);
                    if let Some(moved) = desktop.host.wm.window(drag.window) {
                        if let Mode::Floating(new_rect) = moved.mode {
                            crate::kprintln!(
                                "[mouse] drag       {} to {},{} | window {},{} | side {} {}",
                                drag.title, x, y, new_rect.x, new_rect.y,
                                if x >= 640 { "right" } else { "left" },
                                if y >= 400 { "bottom" } else { "top" }
                            );
                        }
                    }
                    desktop.refresh(compositor);
                }
            }
        }
    }
    true
}

/// Left button released: drop a dragged window or finish a text selection.
pub fn pointer_release(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let mut handled = false;
    if desktop.selection.take().is_some() {
        if let Some(term) = terminal::platform::terminal() {
            if let Some(current) = term.selection() {
                crate::kprintln!(
                    "[mouse] select     Terminal at {},{} | row {} cols {}..{}",
                    x, y, current.row, current.start, current.end
                );
                handled = true;
            }
        }
    }
    if let Some(drag) = desktop.drag.take() {
        if drag.moved {
            if let Some(rect) = desktop.host.wm.visible_rect(drag.window) {
                crate::kprintln!(
                    "[mouse] drag       drop {} at {},{} | window {},{}",
                    drag.title, x, y, rect.x, rect.y
                );
                handled = true;
            }
        }
    }
    handled
}

/// Wheel over the desktop: bar switches workspace, the open quick panel steps
/// the volume, the terminal scrolls its scrollback and Files moves the list.
pub fn wheel(delta: i32, x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    let active = desktop.host.wm.output();
    if y < active.y + 32 {
        let current = desktop.host.wm.active_workspace();
        let next = if delta < 0 {
            (current + 1).min(WORKSPACES as u8)
        } else {
            current.saturating_sub(1).max(1)
        };
        if next != current {
            let _ = desktop.host.switch_workspace(compositor, next);
            desktop.refresh(compositor);
        }
        crate::kprintln!(
            "[mouse] wheel      bar at {},{} | delta {} | workspace {}",
            x, y, delta, desktop.host.wm.active_workspace()
        );
        return true;
    }
    if desktop.host.ui.panel_open() {
        if let Some(next) = change_volume(if delta > 0 { 10 } else { -10 }) {
            desktop.refresh(compositor);
            crate::kprintln!(
                "[mouse] wheel      panel at {},{} | delta {} | volume {}",
                x, y, delta, next
            );
            return true;
        }
        let all = crate::profile::Profile::ALL;
        let index = all.iter().position(|item| *item == crate::profile::current()).unwrap_or(0);
        let next = if delta > 0 { index + 1 } else { index + all.len() - 1 } % all.len();
        crate::profile::apply(all[next]);
        crate::notifications::post("Performance profile changed");
        desktop.refresh(compositor);
        crate::kprintln!(
            "[mouse] wheel      panel at {},{} | delta {} | profile {}",
            x, y, delta, crate::profile::current().short()
        );
        return true;
    }
    if let Some(id) = desktop.host.wm.layout().ok().and_then(|layout| layout.hit(x, y)) {
        let floating = desktop.host.wm.window(id)
            .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
        if let Some(rect) = desktop.host.wm.visible_rect(id) {
            let content = content_rect(rect, floating);
            if content.contains(x, y) {
                if id == desktop.terminal {
                    let moved = terminal::platform::scroll_wheel(delta * 3);
                    crate::kprintln!(
                        "[mouse] wheel      Terminal at {},{} | delta {} | scrollback {}",
                        x, y, delta, if moved { "moved" } else { "at end" }
                    );
                    return true;
                }
                if let Some((fid, session)) = desktop.files.as_mut() {
                    if *fid == id {
                        let changed = session.scroll(delta < 0);
                        if changed {
                            desktop.files_dirty = true;
                            desktop.refresh(compositor);
                        }
                        crate::kprintln!(
                            "[mouse] wheel      Files at {},{} | delta {} | list {}",
                            x, y, delta, if changed { "scrolled" } else { "idle" }
                        );
                        return true;
                    }
                }
            }
        }
    }
    crate::kprintln!("[mouse] wheel      desktop at {},{} | delta {}", x, y, delta);
    true
}

fn change_volume(delta: i32) -> Option<u8> {
    let current = crate::audio::volume()?;
    let next = (current as i32 + delta).clamp(0, 100) as u8;
    change_volume_to(next)
}

fn change_volume_to(percent: u8) -> Option<u8> {
    let percent = percent.min(100);
    match crate::audio::set_volume(percent) {
        Ok(applied) => {
            crate::notifications::post("Volume changed");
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
            crate::notifications::post(if muted { "Audio muted" } else { "Audio unmuted" });
            crate::kprintln!("[audio] mute       {} | ok", if muted { "on" } else { "off" });
            true
        }
        Err(error) => {
            crate::kprintln!("[audio] mute       error: {}", error);
            false
        }
    }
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
        PanelAction::VolumeDown => { change_volume(-10); }
        PanelAction::VolumeUp => { change_volume(10); }
        PanelAction::VolumeSet(percent) => { change_volume_to(percent); }
        PanelAction::VolumeMute => { toggle_mute(); }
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
    for id in [desktop.title_terminal, desktop.title_files].into_iter().flatten() {
        compositor.remove_surface(id);
    }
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
