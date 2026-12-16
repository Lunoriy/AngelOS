use alloc::vec::Vec;

use super::{Axis, InputEvent, MinSize, OutputUi, WindowId, WindowManager, WmError};
use crate::gfx::{tokens, Compositor, Rect, Surface, OPAQUE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind { Terminal, Files, Editor, Settings }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppSurface { pub id: WindowId, pub surface: u32, pub kind: AppKind }

pub struct AppHost {
    pub wm: WindowManager,
    pub ui: OutputUi,
    apps: Vec<AppSurface>,
}

impl AppHost {
    pub fn new(compositor: &mut Compositor) -> Option<Self> {
        let wm = WindowManager::new(compositor.width(), compositor.height()).ok()?;
        let ui = OutputUi::new(compositor)?;
        Some(Self { wm, ui, apps: Vec::new() })
    }

    pub fn apps(&self) -> &[AppSurface] { &self.apps }

    pub fn app(&self, id: WindowId) -> Option<AppSurface> {
        self.apps.iter().find(|app| app.id == id).copied()
    }

    pub fn open_tiled(&mut self, compositor: &mut Compositor, kind: AppKind,
        minimum: MinSize, axis: Option<Axis>) -> Result<WindowId, WmError> {
        let before = self.wm.clone();
        let id = self.wm.open_tiled(minimum, axis)?;
        let rect = self.wm.layout()?.rect(id).ok_or(WmError::StaleId)?;
        let Some(surface) = compositor.add_surface(rect.width, rect.height) else {
            self.wm = before;
            return Err(WmError::Full);
        };
        self.apps.push(AppSurface { id, surface, kind });
        if !self.sync(compositor) {
            self.apps.pop();
            compositor.remove_surface(surface);
            self.wm = before;
            self.sync(compositor);
            return Err(WmError::NoSpace);
        }
        Ok(id)
    }

    pub fn open_float(&mut self, compositor: &mut Compositor, kind: AppKind,
        rect: Rect, minimum: MinSize) -> Result<WindowId, WmError> {
        let before = self.wm.clone();
        let id = self.wm.open_float(rect, minimum)?;
        let rect = self.wm.layout()?.rect(id).ok_or(WmError::StaleId)?;
        let Some(surface) = compositor.add_surface(rect.width, rect.height) else {
            self.wm = before;
            return Err(WmError::Full);
        };
        self.apps.push(AppSurface { id, surface, kind });
        if !self.sync(compositor) {
            self.apps.pop();
            compositor.remove_surface(surface);
            self.wm = before;
            self.sync(compositor);
            return Err(WmError::NoSpace);
        }
        Ok(id)
    }

    pub fn close(&mut self, compositor: &mut Compositor, id: WindowId) -> Result<(), WmError> {
        self.wm.close(id)?;
        if let Some(index) = self.apps.iter().position(|app| app.id == id) {
            let app = self.apps.remove(index);
            compositor.remove_surface(app.surface);
        }
        self.sync(compositor);
        Ok(())
    }

    pub fn route(&mut self, compositor: &mut Compositor,
        event: InputEvent) -> Result<Option<AppSurface>, WmError> {
        let before = self.wm.active_workspace();
        let owner = self.wm.route_input(event)?;
        if before != self.wm.active_workspace() || matches!(event, InputEvent::PointerPress { .. }) {
            self.sync(compositor);
        }
        Ok(owner.and_then(|id| self.app(id)))
    }

    pub fn switch_workspace(&mut self, compositor: &mut Compositor,
        number: u8) -> Result<(), WmError> {
        self.wm.switch_workspace(number)?;
        self.sync(compositor);
        Ok(())
    }

    pub fn focus_next(&mut self, compositor: &mut Compositor, backwards: bool) -> Option<WindowId> {
        let focused = self.wm.focus_next(backwards);
        if focused.is_some() { self.sync(compositor); }
        focused
    }

    pub fn resize_output(&mut self, compositor: &mut Compositor,
        width: i32, height: i32) -> Result<(), WmError> {
        self.wm.resize_output(width, height)?;
        self.sync(compositor);
        Ok(())
    }

    pub fn sync(&mut self, compositor: &mut Compositor) -> bool {
        let Ok(layout) = self.wm.layout() else { return false; };
        for app in &self.apps {
            let Some(window) = self.wm.window(app.id) else { return false; };
            let Some(rect) = layout.rect(app.id) else {
                if let Some(surface) = compositor.surface_mut(app.surface) { surface.visible = false; }
                continue;
            };
            if !compositor.resize_surface(app.surface, rect.width, rect.height) { return false; }
            let Some(surface) = compositor.surface_mut(app.surface) else { return false; };
            let z = match window.mode {
                super::Mode::Tiled => 10,
                super::Mode::Floating(_) => 100 + layout.floats.iter()
                    .find(|float| float.id == app.id).map(|float| float.z as i32).unwrap_or(0),
            };
            if !surface.visible || surface.x != rect.x || surface.y != rect.y
                || surface.z != z || surface.clip != rect {
                surface.visible = true;
                surface.x = rect.x;
                surface.y = rect.y;
                surface.z = z;
                surface.clip = rect;
                surface.opacity = OPAQUE;
                surface.invalidate_all();
            }
            surface.shadow = matches!(window.mode, super::Mode::Floating(_));
            surface.set_blur_radius(tokens::BLUR_RADIUS);
        }
        self.ui.paint(&self.wm, compositor)
    }

    pub fn draw<F>(&mut self, compositor: &mut Compositor, mut paint: F)
    where F: FnMut(AppKind, WindowId, Rect, bool, &mut Surface) {
        let Ok(layout) = self.wm.layout() else { return; };
        for app in &self.apps {
            let Some(rect) = layout.rect(app.id) else { continue; };
            if let Some(surface) = compositor.surface_mut(app.surface) {
                paint(app.kind, app.id, rect, layout.focused == Some(app.id), surface);
            }
        }
    }
}
