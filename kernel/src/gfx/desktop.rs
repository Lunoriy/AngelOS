use super::{platform, Compositor, Rect};
use super::wm::{AppHost, AppKind, Axis, Direction, InputEvent, MinSize, Mode, WindowId};
use crate::{auth_gate, files_ui, terminal};

struct Desktop {
    host: AppHost,
    terminal: WindowId,
    files: Option<(WindowId, files_ui::Session)>,
    files_rect: Option<Rect>,
    files_dirty: bool,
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
        files_rect: None, files_dirty: true };
    desktop.refresh(compositor);
    *state() = Some(desktop);
    true
}

impl Desktop {
    fn refresh(&mut self, compositor: &mut Compositor) {
        if !self.host.sync(compositor) { return; }
        let Ok(layout) = self.host.wm.layout() else { return; };
        if let Some(rect) = layout.rect(self.terminal) {
            if let Some(app) = self.host.app(self.terminal) {
                let floating = self.host.wm.window(self.terminal)
                    .is_some_and(|window| matches!(window.mode, Mode::Floating(_)));
                terminal::platform::relayout_tile(compositor, app.surface, rect, floating);
            }
        }
        if let Some((id, session)) = &self.files {
            if let Some(rect) = layout.rect(*id) {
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
        _ => None,
    }
}

pub fn pointer_click(x: i32, y: i32) -> bool {
    let Some(desktop) = state().as_mut() else { return false; };
    let Some(compositor) = platform::compositor() else { return false; };
    let owner = desktop.host.route(compositor, InputEvent::PointerPress { x, y }).ok().flatten();
    if let Some(app) = owner {
        if app.kind == AppKind::Files {
            if let (Some((_, session)), Ok(layout)) = (&mut desktop.files, desktop.host.wm.layout()) {
                if let Some(rect) = layout.rect(app.id) {
                    if let Some(surface) = compositor.surface_mut(app.surface) {
                        if session.click(surface, rect, x, y) { desktop.files_dirty = true; }
                    }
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
