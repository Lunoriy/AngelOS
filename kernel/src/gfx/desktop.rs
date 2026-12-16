use super::{platform, settings, Compositor, Rect};
use super::wm::{AppHost, AppKind, Axis, Direction, InputEvent, MinSize, Mode, WindowId};
use crate::{auth_gate, editor, files_ui, input, terminal};

struct Desktop {
    host: AppHost,
    terminal: WindowId,
    files: Option<(WindowId, files_ui::Session)>,
    files_rect: Option<Rect>,
    files_dirty: bool,
    editor: Option<(WindowId, editor::desktop::Session)>,
    editor_rect: Option<Rect>,
    editor_dirty: bool,
    settings: Option<(WindowId, settings::Panel)>,
    settings_rect: Option<Rect>,
    settings_dirty: bool,
    values: settings::Values,
}

static mut DESKTOP: Option<Desktop> = None;

fn state() -> &'static mut Option<Desktop> {
    unsafe { &mut *core::ptr::addr_of_mut!(DESKTOP) }
}

pub fn active() -> bool { state().is_some() }

pub fn start() -> bool {
    if auth_gate::authorize(auth_gate::Scope::DesktopSurface).is_err() { return false; }
    let Some(compositor) = platform::compositor() else { return false; };
    let Some(mut host) = AppHost::new(compositor) else { return false; };
    let Ok(terminal_id) = host.open_tiled(compositor, AppKind::Terminal,
        MinSize::new(320, 240), None) else { return false; };
    let terminal_surface = host.app(terminal_id).unwrap().surface;
    let terminal_rect = host.wm.layout().ok().and_then(|layout| layout.rect(terminal_id)).unwrap();
    if !terminal::platform::bind_tile(compositor, terminal_surface, terminal_rect) { return false; }
    let files = if auth_gate::authorize(auth_gate::Scope::UserFiles).is_ok() {
        host.open_tiled(compositor, AppKind::Files, MinSize::new(320, 240), Some(Axis::LeftRight))
            .ok().map(|id| (id, files_ui::Session::new()))
    } else { None };
    let _ = host.wm.focus(terminal_id);
    let mut desktop = Desktop { host, terminal: terminal_id, files,
        files_rect: None, files_dirty: true, editor: None, editor_rect: None,
        editor_dirty: false, settings: None, settings_rect: None,
        settings_dirty: false, values: settings::Values::default() };
    desktop.refresh(compositor);
    *state() = Some(desktop);
    true
}

impl Desktop {
    fn active_values(&self) -> settings::Values {
        self.settings.as_ref().map(|(_, panel)| panel.preview()).unwrap_or(self.values)
    }

    fn refresh(&mut self, compositor: &mut Compositor) {
        if !self.host.sync(compositor) { return; }
        let Ok(layout) = self.host.wm.layout() else { return; };
        let values = self.active_values();
        if let Some(rect) = layout.rect(self.terminal) {
            if let Some(app) = self.host.app(self.terminal) {
                let floating = self.host.wm.window(self.terminal)
                    .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
                terminal::platform::relayout_tile(compositor, app.surface, rect, floating);
                terminal::platform::set_tile_material(compositor, app.surface,
                    values.alpha(), values.blur_px as i32,
                    values.floating_radius_px as i32, floating);
            }
        }
        if let Some((id, session)) = &self.files {
            if let Some(rect) = layout.rect(*id) {
                if let Some(app) = self.host.app(*id) {
                    if self.files_dirty || self.files_rect != Some(rect) {
                        if let Some(surface) = compositor.surface_mut(app.surface) {
                            session.paint_with_style(surface, rect, values.alpha(),
                                values.floating_radius_px as i32);
                            self.files_rect = Some(rect);
                            self.files_dirty = false;
                        }
                    }
                }
            }
        }
        if let Some((id, session)) = &mut self.editor {
            if let (Some(rect), Some(app)) = (layout.rect(*id), self.host.app(*id)) {
                if self.editor_dirty || self.editor_rect != Some(rect) {
                    if let Some(surface) = compositor.surface_mut(app.surface) {
                        let radius = if surface.shadow { values.floating_radius_px as i32 } else { 0 };
                        session.paint(surface, rect, values.alpha(), radius);
                        self.editor_rect = Some(rect);
                        self.editor_dirty = false;
                    }
                }
            }
        }
        if let Some((id, panel)) = &self.settings {
            if let (Some(rect), Some(app)) = (layout.rect(*id), self.host.app(*id)) {
                if self.settings_dirty || self.settings_rect != Some(rect) {
                    if let Some(surface) = compositor.surface_mut(app.surface) {
                        panel.paint(surface);
                        self.settings_rect = Some(rect);
                        self.settings_dirty = false;
                    }
                }
            }
        }
        for app in self.host.apps() {
            if let Some(surface) = compositor.surface_mut(app.surface) {
                surface.set_blur_radius(values.blur_px as i32);
            }
        }
        compositor.frame();
    }

    fn change_settings(&mut self, compositor: &mut Compositor, action: settings::Action) {
        if action == settings::Action::Changed {
            let values = self.active_values();
            if self.host.wm.set_gaps(values.inner_gap_px as i32,
                values.outer_gap_px as i32).is_err() {
                if let Some((_, panel)) = &mut self.settings { panel.reject_preview(); }
                return;
            }
        }
        if action == settings::Action::Applied {
            self.values = self.active_values();
        }
        if action == settings::Action::Cancelled {
            let values = self.active_values();
            let _ = self.host.wm.set_gaps(values.inner_gap_px as i32,
                values.outer_gap_px as i32);
        }
        self.files_dirty = true;
        self.editor_dirty = true;
        self.settings_dirty = true;
        if action == settings::Action::Cancelled {
            self.close_focused(compositor);
            return;
        }
        self.refresh(compositor);
    }

    fn close_focused(&mut self, compositor: &mut Compositor) {
        let Some(id) = self.host.wm.focused() else { return; };
        if id == self.terminal { return; }
        if self.host.close(compositor, id).is_ok() {
            if self.files.as_ref().is_some_and(|(files, _)| *files == id) {
                self.files = None;
                self.files_rect = None;
            }
            if self.editor.as_ref().is_some_and(|(editor, _)| *editor == id) {
                self.editor = None;
                self.editor_rect = None;
            }
            if self.settings.as_ref().is_some_and(|(settings, _)| *settings == id) {
                self.settings = None;
                self.settings_rect = None;
                let _ = self.host.wm.set_gaps(self.values.inner_gap_px as i32,
                    self.values.outer_gap_px as i32);
                self.files_dirty = true;
                self.editor_dirty = true;
            }
            self.refresh(compositor);
        }
    }
}

/// Route one keyboard byte to the visible focused app.
pub fn route_key(byte: u8) -> Option<u8> {
    let Some(desktop) = state().as_mut() else { return Some(byte); };
    let Some(compositor) = platform::compositor() else { return None; };
    let owner = desktop.host.route(compositor, InputEvent::Key).ok().flatten()?;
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
        AppKind::Editor => {
            let arrow = if byte == 0x1b { escape_arrow() } else { None };
            let action = if let Some((_, session)) = &mut desktop.editor {
                if let Some(code) = arrow {
                    session.key(0x1b);
                    session.key(b'[');
                    session.key(code)
                } else if byte == 0x1b { editor::desktop::Action::None }
                else { session.key(byte) }
            } else { editor::desktop::Action::None };
            if action == editor::desktop::Action::Close { desktop.close_focused(compositor); }
            else { desktop.editor_dirty = true; desktop.refresh(compositor); }
            None
        }
        AppKind::Settings => {
            let arrow = if byte == 0x1b { escape_arrow() } else { None };
            let action = if let Some((_, panel)) = &mut desktop.settings {
                if let Some(code) = arrow { panel.arrow(code) } else { panel.key(byte) }
            } else { settings::Action::None };
            desktop.change_settings(compositor, action);
            None
        }
    }
}

fn escape_arrow() -> Option<u8> {
    fn next() -> Option<u8> {
        for _ in 0..200_000 {
            if let Some(byte) = input::try_read() { return Some(byte); }
            core::hint::spin_loop();
        }
        None
    }
    match next() {
        Some(b'[') => next(),
        Some(byte) => { input::unread(byte); None }
        None => None,
    }
}

pub fn pointer_click(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    let owner = desktop.host.route(compositor, InputEvent::PointerPress { x, y }).ok().flatten();
    if let Some(app) = owner {
        if let Ok(layout) = desktop.host.wm.layout() {
            if let Some(rect) = layout.rect(app.id) {
                match app.kind {
                    AppKind::Files => {
                        if let (Some((_, session)), Some(surface)) =
                            (&mut desktop.files, compositor.surface_mut(app.surface)) {
                            if session.click(surface, rect, x, y) { desktop.files_dirty = true; }
                        }
                    }
                    AppKind::Editor => {
                        if let Some((_, session)) = &mut desktop.editor {
                            if session.click(rect, x, y) { desktop.editor_dirty = true; }
                        }
                    }
                    AppKind::Settings => {
                        let action = desktop.settings.as_mut().map(|(_, panel)| panel.click(rect, x, y))
                            .unwrap_or(settings::Action::None);
                        desktop.change_settings(compositor, action);
                    }
                    AppKind::Terminal => {}
                }
            }
        }
    }
    desktop.refresh(compositor);
    true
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

pub fn open_editor(path: &str) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some((id, _)) = &desktop.editor {
        let _ = desktop.host.wm.focus(*id);
        desktop.refresh(compositor);
        return true;
    }
    let Ok(id) = desktop.host.open_tiled(compositor, AppKind::Editor,
        MinSize::new(320, 240), None) else { return false; };
    let Some(rect) = desktop.host.wm.layout().ok().and_then(|layout| layout.rect(id)) else {
        let _ = desktop.host.close(compositor, id);
        return false;
    };
    match editor::desktop::Session::open(path, rect) {
        Ok(session) => desktop.editor = Some((id, session)),
        Err(error) => {
            let _ = desktop.host.close(compositor, id);
            crate::kprintln!("[edit] error     {}: {}", path, error);
            return true;
        }
    }
    desktop.editor_dirty = true;
    desktop.refresh(compositor);
    true
}

pub fn open_settings() -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    if let Some((id, _)) = &desktop.settings {
        let _ = desktop.host.wm.focus(*id);
        desktop.refresh(compositor);
        return true;
    }
    let work = desktop.host.wm.work_area();
    let width = 480.min(work.width);
    let height = 400.min(work.height);
    let rect = Rect::new(work.x + (work.width - width) / 2,
        work.y + (work.height - height) / 2, width, height);
    if let Ok(id) = desktop.host.open_float(compositor, AppKind::Settings,
        rect, MinSize::new(320, 240)) {
        desktop.settings = Some((id, settings::Panel::new(desktop.values)));
        desktop.settings_dirty = true;
        desktop.refresh(compositor);
    }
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
                let margin = terminal::platform::MARGIN;
                let rect = Rect::new(work.x + margin, work.y + margin,
                    work.width - 2 * margin, work.height - 2 * margin);
                let _ = desktop.host.wm.move_float(id, rect);
            }
        }
    }
    desktop.refresh(compositor);
    true
}

pub fn work_rect() -> Option<Rect> {
    state().as_ref().and_then(|desktop| desktop.host.wm.layout().ok().map(|layout| layout.work))
}
