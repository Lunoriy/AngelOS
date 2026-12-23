use alloc::vec::Vec;

use super::{Axis, InputEvent, MinSize, OutputLayout, OutputUi, WindowId, WindowManager, WmError};
use crate::gfx::icons::Icon;
use crate::gfx::{tokens, Compositor, Rect, Surface, OPAQUE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppKind {
    Terminal, Files, Browser, Editor, Viewer, Settings, Monitor,
    Calculator, Calendar, Paint, Mines, Puzzle, Snake,
}

impl AppKind {
    /// Every app, in launcher order.
    pub const ALL: [AppKind; 13] = [
        AppKind::Terminal, AppKind::Files, AppKind::Browser, AppKind::Editor, AppKind::Viewer,
        AppKind::Settings, AppKind::Monitor, AppKind::Calculator, AppKind::Calendar,
        AppKind::Paint, AppKind::Mines, AppKind::Puzzle, AppKind::Snake,
    ];

    pub fn title(self) -> &'static str {
        match self {
            AppKind::Terminal => "Terminal",
            AppKind::Files => "Files",
            AppKind::Browser => "Browser",
            AppKind::Editor => "Editor",
            AppKind::Viewer => "Images",
            AppKind::Settings => "Settings",
            AppKind::Monitor => "Monitor",
            AppKind::Calculator => "Calculator",
            AppKind::Calendar => "Calendar",
            AppKind::Paint => "Paint",
            AppKind::Mines => "Minesweeper",
            AppKind::Puzzle => "2048",
            AppKind::Snake => "Snake",
        }
    }

    /// Extra words the launcher search accepts, lower case.
    pub fn keywords(self) -> &'static str {
        match self {
            AppKind::Terminal => "shell console command prompt konsole",
            AppKind::Files => "folder explorer browse dateien ordner",
            AppKind::Browser => "web internet www firefox chrome video seite",
            AppKind::Editor => "text notes write notizen",
            AppKind::Viewer => "picture photo png jpeg gif bmp bilder",
            AppKind::Settings => "preferences wallpaper network account einstellungen",
            AppKind::Monitor => "system cpu memory process task manager",
            AppKind::Calculator => "math numbers rechner",
            AppKind::Calendar => "date clock time kalender uhr",
            AppKind::Paint => "draw picture brush malen zeichnen",
            AppKind::Mines => "game bombs spiel",
            AppKind::Puzzle => "game numbers tiles spiel",
            AppKind::Snake => "game spiel",
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            AppKind::Terminal => Icon::Terminal,
            AppKind::Files => Icon::Folder,
            AppKind::Browser => Icon::Network,
            AppKind::Editor => Icon::Notes,
            AppKind::Viewer => Icon::Image,
            AppKind::Settings => Icon::Settings,
            AppKind::Monitor => Icon::Monitor,
            AppKind::Calculator => Icon::Calculator,
            AppKind::Calendar => Icon::Calendar,
            AppKind::Paint => Icon::Paint,
            AppKind::Mines => Icon::Mines,
            AppKind::Puzzle => Icon::Puzzle,
            AppKind::Snake => Icon::Snake,
        }
    }

    /// True when the title begins with the query.
    pub fn starts_with(self, query: &str) -> bool {
        let query = query.trim().as_bytes();
        self.title().as_bytes().get(..query.len()).is_some_and(|start| start.eq_ignore_ascii_case(query))
    }

    /// True when the title or a keyword contains the lower-case query.
    pub fn matches(self, query: &str) -> bool {
        let query = query.trim();
        if query.is_empty() || self.keywords().contains(query) {
            return true;
        }
        let title = self.title().as_bytes();
        title.windows(query.len()).any(|part| part.eq_ignore_ascii_case(query.as_bytes()))
    }
}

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
        let before_workspace = self.wm.active_workspace();
        let before_output = self.wm.active_output();
        let owner = self.wm.route_input(event)?;
        // Focusing another window on the same workspace changes no pixels of
        // the WM layer; the caller repaints the app that changed. Only a
        // workspace or output switch needs a full sync here.
        if before_workspace != self.wm.active_workspace()
            || before_output != self.wm.active_output() {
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

    pub fn add_output(&mut self, compositor: &mut Compositor, id: u8,
        rect: Rect) -> Result<(), WmError> {
        let before = self.wm.clone();
        self.wm.add_output(id, rect)?;
        if !self.sync(compositor) {
            self.wm = before;
            self.sync(compositor);
            return Err(WmError::NoSpace);
        }
        Ok(())
    }

    pub fn remove_output(&mut self, compositor: &mut Compositor, id: u8) -> Result<(), WmError> {
        let before = self.wm.clone();
        self.wm.remove_output(id)?;
        if !self.sync(compositor) {
            self.wm = before;
            self.sync(compositor);
            return Err(WmError::NoSpace);
        }
        Ok(())
    }

    pub fn set_output_rect(&mut self, compositor: &mut Compositor, id: u8,
        rect: Rect) -> Result<(), WmError> {
        let before = self.wm.clone();
        self.wm.set_output_rect(id, rect)?;
        if !self.sync(compositor) {
            self.wm = before;
            self.sync(compositor);
            return Err(WmError::NoSpace);
        }
        Ok(())
    }

    pub fn cycle_output(&mut self, compositor: &mut Compositor, forward: bool) -> Option<u8> {
        let id = self.wm.cycle_output(forward)?;
        self.sync(compositor);
        Some(id)
    }

    fn layouts(&self) -> Option<Vec<OutputLayout>> {
        let mut layouts = Vec::new();
        for output in self.wm.outputs() {
            layouts.push(self.wm.output_layout(output.id).ok()?);
        }
        Some(layouts)
    }

    fn canvas_size(&self) -> Option<(i32, i32)> {
        let mut width = 0;
        let mut height = 0;
        for output in self.wm.outputs() {
            width = width.max(output.rect.right());
            height = height.max(output.rect.bottom());
        }
        if width <= 0 || height <= 0 { return None; }
        Some((width, height))
    }

    pub fn sync(&mut self, compositor: &mut Compositor) -> bool {
        let Some((width, height)) = self.canvas_size() else { return false; };
        if compositor.width() != width || compositor.height() != height {
            if !compositor.set_canvas(width, height) { return false; }
        }
        let Some(layouts) = self.layouts() else { return false; };
        for app in &self.apps {
            let Some(window) = self.wm.window(app.id) else { return false; };
            let rect = self.wm.window_output(app.id)
                .and_then(|output| layouts.iter().find(|layout| layout.output == output))
                .and_then(|layout| layout.rect(app.id).map(|rect| (layout, rect)));
            let Some((layout, rect)) = rect else {
                if let Some(surface) = compositor.surface_mut(app.surface) { surface.visible = false; }
                continue;
            };
            // A floating window has a 28 px title strip at the top; the app
            // surface starts below it. Tiled windows fill their rect.
            let content = match window.mode {
                super::Mode::Tiled => rect,
                super::Mode::Floating(_) => Rect::new(rect.x, rect.y + tokens::FLOAT_TITLE_HEIGHT,
                    rect.width, (rect.height - tokens::FLOAT_TITLE_HEIGHT).max(1)),
            };
            if !compositor.resize_surface(app.surface, content.width, content.height) { return false; }
            let Some(surface) = compositor.surface_mut(app.surface) else { return false; };
            let z = match window.mode {
                super::Mode::Tiled => 10,
                // The title strip of a window sits one layer above its content
                // and below the next window.
                super::Mode::Floating(_) => 100 + 2 * layout.floats.iter()
                    .find(|float| float.id == app.id).map(|float| float.z as i32).unwrap_or(0),
            };
            if !surface.visible || surface.x != content.x || surface.y != content.y
                || surface.z != z || surface.clip != content {
                surface.visible = true;
                surface.x = content.x;
                surface.y = content.y;
                surface.z = z;
                surface.clip = content;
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
        let Some(layouts) = self.layouts() else { return; };
        for layout in &layouts {
            for app in &self.apps {
                let Some(rect) = layout.rect(app.id) else { continue; };
                if let Some(surface) = compositor.surface_mut(app.surface) {
                    paint(app.kind, app.id, rect, layout.focused == Some(app.id), surface);
                }
            }
        }
    }
}
