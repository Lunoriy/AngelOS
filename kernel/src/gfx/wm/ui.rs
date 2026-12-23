//! The desktop chrome: top bar, launcher, quick settings, context menu, toast.
//!
//! Every popup describes its controls once, as a list of rectangles with an
//! action. Painting, hover and hit testing all read that list, so a control
//! can never be drawn in one place and clicked in another.

use alloc::{format, string::String, vec::Vec};

use super::{AppKind, OutputLayout, WindowManager, WORKSPACES};
use crate::gfx::font;
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets::{self, Look};
use crate::gfx::{tokens, Compositor, Rect, Surface, OPAQUE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    /// Quick settings and launcher buttons in the top bar.
    Toggle, ToggleStart,
    Workspace(u8),
    /// Close every popup.
    Dismiss,
    /// A click on the popup that hits no control.
    Nothing,
    Open(AppKind), CloseWindow, ToggleFloat, NextWallpaper,
    Profile, VolumeSet(u8), VolumeMute, Notifications, ClearNotes,
    Shutdown, Reboot, Logout,
}

/// One clickable rectangle of a popup, in popup coordinates.
#[derive(Clone, Copy)]
struct Control { rect: Rect, action: PanelAction }

/// What the short message under the top bar shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Toast {
    Message(&'static str),
    Volume(u8, bool),
}

/// Live values the bar and the quick settings show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub clock: String,
    pub date: String,
    pub title: String,
    pub user: String,
    pub uptime: String,
    pub layout: &'static str,
    pub profile: &'static str,
    pub volume: Option<u8>,
    pub muted: bool,
    pub notifications: bool,
    pub notes: [Option<&'static str>; NOTES],
    pub link: bool,
    pub address: String,
}

/// Notifications kept in the quick settings.
pub const NOTES: usize = 3;

const BAR_Z: i32 = i32::MAX - 4;
const TOAST_Z: i32 = i32::MAX - 3;
const POPUP_Z: i32 = i32::MAX - 1;
const BAR_HEIGHT: i32 = super::BAR_HEIGHT;
const POPUP_TOP: i32 = BAR_HEIGHT + 8;
const MARGIN: i32 = 8;

const PANEL_W: i32 = 372;
const PANEL_H: i32 = 484;
const START_W: i32 = 560;
const START_H: i32 = 476;
const CONTEXT_W: i32 = 232;
const CONTEXT_ROW: i32 = 34;
const CONTEXT_H: i32 = 16 + 6 * CONTEXT_ROW + 2 * 9;
const TOAST_W: i32 = 340;
const TOAST_H: i32 = 56;

const START_BUTTON: Rect = Rect::new(8, 4, 104, 24);
const WORKSPACE_LEFT: i32 = 124;
const WORKSPACE_W: i32 = 28;
const TITLE_LEFT: i32 = WORKSPACE_LEFT + WORKSPACES as i32 * WORKSPACE_W + 16;
const QUICK_W: i32 = 138;
const CLOCK_HALF: i32 = 96;
const COLUMNS: usize = 4;

pub struct OutputUi {
    surface: u32,
    panel: u32,
    start: u32,
    context: u32,
    toast_surface: u32,
    width: i32,
    height: i32,
    /// What the full-screen layer shows: floats never change its pixels.
    last_layouts: Vec<OutputLayout>,
    last_occupied: Vec<[bool; WORKSPACES]>,
    last_active: Rect,
    bar_dirty: bool,
    popup_dirty: bool,
    toast_dirty: bool,
    status: Status,
    panel_open: bool,
    start_open: bool,
    context_open: bool,
    context_pos: (i32, i32),
    toast: Option<Toast>,
    power_armed: Option<PanelAction>,
    popup_radius: i32,
    hover: Option<PanelAction>,
    query: String,
    selected: usize,
}

impl OutputUi {
    pub fn new(compositor: &mut Compositor) -> Option<Self> {
        let width = compositor.width();
        let height = compositor.height();
        let sizes = [(width, height), (PANEL_W, PANEL_H), (START_W, START_H),
            (CONTEXT_W, CONTEXT_H), (TOAST_W, TOAST_H)];
        let mut ids = [0u32; 5];
        for (index, (w, h)) in sizes.iter().enumerate() {
            let Some(id) = compositor.add_surface(*w, *h) else {
                for id in &ids[..index] { compositor.remove_surface(*id); }
                return None;
            };
            ids[index] = id;
        }
        for (index, id) in ids.iter().enumerate() {
            let layer = compositor.surface_mut(*id)?;
            layer.opacity = OPAQUE;
            layer.z = match index { 0 => BAR_Z, 4 => TOAST_Z, _ => POPUP_Z };
            if index > 0 {
                layer.visible = false;
                layer.shadow = true;
                layer.set_blur_radius(tokens::BLUR_RADIUS);
            }
        }
        Some(Self {
            surface: ids[0], panel: ids[1], start: ids[2], context: ids[3], toast_surface: ids[4],
            width, height, last_layouts: Vec::new(), last_occupied: Vec::new(),
            last_active: Rect::new(0, 0, width, height),
            bar_dirty: true, popup_dirty: true, toast_dirty: true,
            status: Status { clock: String::from("--:--"), layout: "US", profile: "max",
                notifications: true, ..Status::default() },
            panel_open: false, start_open: false, context_open: false, context_pos: (0, 0),
            toast: None, power_armed: None, popup_radius: tokens::POPUP_RADIUS,
            hover: None, query: String::new(), selected: 0,
        })
    }

    pub fn surface(&self) -> u32 { self.surface }
    pub fn panel_open(&self) -> bool { self.panel_open }
    pub fn start_open(&self) -> bool { self.start_open }
    pub fn context_open(&self) -> bool { self.context_open }

    pub fn set_status(&mut self, status: Status) {
        if self.status == status { return; }
        // The uptime changes every minute and only the open panel shows it.
        self.bar_dirty = true;
        self.popup_dirty |= self.panel_open || self.start_open;
        self.status = status;
    }

    pub fn set_toast(&mut self, toast: Option<Toast>) {
        if self.toast != toast { self.toast = toast; self.toast_dirty = true; }
    }

    pub fn set_power_armed(&mut self, action: Option<PanelAction>) {
        if self.power_armed != action { self.power_armed = action; self.popup_dirty = true; }
    }

    pub fn set_popup_radius(&mut self, radius: i32) {
        let radius = radius.clamp(0, tokens::POPUP_RADIUS);
        if self.popup_radius != radius { self.popup_radius = radius; self.popup_dirty = true; }
    }

    // ---- geometry -------------------------------------------------------

    fn fitted(&self, x: i32, width: i32, height: i32) -> Rect {
        let active = self.last_active;
        let y = active.y + POPUP_TOP;
        Rect::new(x.max(active.x + 4), y,
            width.min((active.width - 2 * MARGIN).max(120)),
            height.min((active.bottom() - y - 4).max(120)))
    }

    fn panel_rect(&self) -> Rect {
        self.fitted(self.last_active.right() - PANEL_W - MARGIN, PANEL_W, PANEL_H)
    }

    fn start_rect(&self) -> Rect {
        self.fitted(self.last_active.x + MARGIN, START_W, START_H)
    }

    fn context_rect(&self) -> Rect {
        Rect::new(self.context_pos.0, self.context_pos.1, CONTEXT_W, CONTEXT_H)
    }

    fn toast_rect(&self) -> Rect {
        Rect::new(self.last_active.right() - TOAST_W - MARGIN - 4, self.last_active.y + POPUP_TOP + 4,
            TOAST_W, TOAST_H)
    }

    fn slider_rect() -> Rect { Rect::new(60, 218, PANEL_W - 60 - 76, 40) }

    fn panel_controls(&self) -> Vec<Control> {
        let mut controls = Vec::new();
        let mut add = |x, y, w, h, action| controls.push(Control { rect: Rect::new(x, y, w, h), action });
        let half = (PANEL_W - 32 - 8) / 2;
        add(PANEL_W - 52, 18, 36, 36, PanelAction::Open(AppKind::Settings));
        add(16, 72, half, 60, PanelAction::Open(AppKind::Monitor));
        add(24 + half, 72, half, 60, PanelAction::Profile);
        add(16, 140, half, 60, PanelAction::Notifications);
        add(24 + half, 140, half, 60, PanelAction::VolumeMute);
        let slider = Self::slider_rect();
        add(slider.x, slider.y, slider.width, slider.height, PanelAction::VolumeSet(0));
        if self.status.notes[0].is_some() {
            add(PANEL_W - 76, 276, 60, 24, PanelAction::ClearNotes);
        }
        let third = (PANEL_W - 32 - 16) / 3;
        for (index, action) in [PanelAction::Logout, PanelAction::Reboot, PanelAction::Shutdown]
            .into_iter().enumerate() {
            add(16 + index as i32 * (third + 8), PANEL_H - 60, third, 44, action);
        }
        controls
    }

    /// Apps the launcher shows for the current query.
    fn results(&self) -> Vec<AppKind> {
        let mut found: Vec<AppKind> = AppKind::ALL.into_iter().filter(|kind| kind.matches(&self.query)).collect();
        // A title that starts with the query comes before a keyword match.
        found.sort_by_key(|kind| !kind.starts_with(&self.query));
        found
    }

    fn start_controls(&self) -> Vec<Control> {
        let mut controls = Vec::new();
        let tile = (START_W - 32 - (COLUMNS as i32 - 1) * 8) / COLUMNS as i32;
        for (index, kind) in self.results().into_iter().enumerate() {
            let column = (index % COLUMNS) as i32;
            let row = (index / COLUMNS) as i32;
            controls.push(Control {
                rect: Rect::new(16 + column * (tile + 8), 72 + row * 112, tile, 104),
                action: PanelAction::Open(kind),
            });
        }
        for (index, action) in [PanelAction::Logout, PanelAction::Reboot, PanelAction::Shutdown]
            .into_iter().enumerate() {
            controls.push(Control {
                rect: Rect::new(START_W - 16 - (3 - index as i32) * 44 + 8, START_H - 50, 36, 36), action,
            });
        }
        controls
    }

    fn context_controls(&self) -> Vec<Control> {
        let actions = [PanelAction::Open(AppKind::Terminal), PanelAction::Open(AppKind::Files),
            PanelAction::ToggleFloat, PanelAction::CloseWindow,
            PanelAction::NextWallpaper, PanelAction::Open(AppKind::Settings)];
        actions.into_iter().enumerate().map(|(index, action)| Control {
            // A 9 px gap after every second row holds the divider.
            rect: Rect::new(8, 8 + index as i32 * CONTEXT_ROW + (index as i32 / 2) * 9,
                CONTEXT_W - 16, CONTEXT_ROW),
            action,
        }).collect()
    }

    fn open_popup(&self) -> Option<(Rect, Vec<Control>)> {
        if self.panel_open { return Some((self.panel_rect(), self.panel_controls())); }
        if self.start_open { return Some((self.start_rect(), self.start_controls())); }
        if self.context_open { return Some((self.context_rect(), self.context_controls())); }
        None
    }

    /// Screen rectangle of a control in the open popup.
    pub fn control_rect(&self, action: PanelAction) -> Option<Rect> {
        let (popup, controls) = self.open_popup()?;
        controls.iter().find(|control| control.action == action)
            .map(|control| control.rect.translate(popup.x, popup.y))
    }

    /// Volume under the pointer while the quick settings slider is dragged.
    pub fn slider_at(&self, x: i32) -> u8 {
        let slider = Self::slider_rect().translate(self.panel_rect().x, 0);
        widgets::slider_value(slider, x) as u8
    }

    fn bar_action(&self, x: i32, y: i32) -> Option<PanelAction> {
        let active = self.last_active;
        let (x, y) = (x - active.x, y - active.y);
        if y < 0 || y >= BAR_HEIGHT || x < 0 || x >= active.width { return None; }
        if x >= active.width - QUICK_W - MARGIN { return Some(PanelAction::Toggle); }
        if x < START_BUTTON.right() { return Some(PanelAction::ToggleStart); }
        let slot = (x - WORKSPACE_LEFT).div_euclid(WORKSPACE_W);
        if (0..WORKSPACES as i32).contains(&slot) {
            return Some(PanelAction::Workspace(slot as u8 + 1));
        }
        if (x - active.width / 2).abs() < CLOCK_HALF {
            return Some(PanelAction::Open(AppKind::Calendar));
        }
        None
    }

    pub fn action_at(&self, x: i32, y: i32) -> Option<PanelAction> {
        // The bar stays live while a popup is open, so a second click on the
        // same button closes it.
        if let Some(action) = self.bar_action(x, y) { return Some(action); }
        let (popup, controls) = self.open_popup()?;
        if !popup.contains(x, y) { return Some(PanelAction::Dismiss); }
        let (lx, ly) = (x - popup.x, y - popup.y);
        let action = controls.iter().find(|control| control.rect.contains(lx, ly))
            .map_or(PanelAction::Nothing, |control| control.action);
        Some(match action {
            PanelAction::VolumeSet(_) => PanelAction::VolumeSet(self.slider_at(x)),
            other => other,
        })
    }

    // ---- state changes --------------------------------------------------

    fn show(&mut self, panel: bool, start: bool, context: bool) {
        self.panel_open = panel;
        self.start_open = start;
        self.context_open = context;
        self.hover = None;
        self.bar_dirty = true;
        self.popup_dirty = true;
        self.toast_dirty = true;
    }

    pub fn toggle_panel(&mut self) { let open = !self.panel_open; self.show(open, false, false); }

    pub fn toggle_start(&mut self) {
        let open = !self.start_open;
        self.query.clear();
        self.selected = 0;
        self.show(false, open, false);
    }

    pub fn close_panel(&mut self) {
        if self.panel_open || self.start_open || self.context_open { self.show(false, false, false); }
    }

    /// Open the desktop context menu at a screen position inside the active output.
    pub fn open_context(&mut self, x: i32, y: i32) {
        let active = self.last_active;
        let top = active.y + BAR_HEIGHT + 4;
        let x = x.clamp(active.x + 4, (active.right() - CONTEXT_W - 4).max(active.x + 4));
        let y = y.clamp(top, (active.bottom() - CONTEXT_H - 4).max(top));
        self.context_pos = (x, y);
        self.show(false, false, true);
    }

    /// Follow the pointer. Returns true when something has to be repainted.
    pub fn set_hover(&mut self, x: i32, y: i32) -> bool {
        let hover = match self.action_at(x, y) {
            Some(PanelAction::VolumeSet(_)) => Some(PanelAction::VolumeSet(0)),
            Some(PanelAction::Dismiss | PanelAction::Nothing) => None,
            other => other,
        };
        if hover == self.hover { return false; }
        self.hover = hover;
        if let (true, Some(PanelAction::Open(kind))) = (self.start_open, hover) {
            if let Some(index) = self.results().iter().position(|entry| *entry == kind) {
                self.selected = index;
            }
        }
        self.bar_dirty = true;
        self.popup_dirty |= self.panel_open || self.start_open || self.context_open;
        true
    }

    /// Type into the launcher search.
    pub fn search(&mut self, byte: u8) {
        if self.query.len() < 24 && (byte.is_ascii_graphic() || byte == b' ') {
            self.query.push(byte.to_ascii_lowercase() as char);
            self.selected = 0;
            self.popup_dirty = true;
        }
    }

    pub fn search_backspace(&mut self) {
        self.query.pop();
        self.selected = 0;
        self.popup_dirty = true;
    }

    /// Move the launcher selection by columns and rows.
    pub fn move_selection(&mut self, dx: i32, dy: i32) {
        let count = self.results().len() as i32;
        if count == 0 { return; }
        let next = self.selected as i32 + dx + dy * COLUMNS as i32;
        if (0..count).contains(&next) { self.selected = next as usize; }
        self.popup_dirty = true;
    }

    pub fn selected_app(&self) -> Option<AppKind> {
        self.results().get(self.selected).copied()
    }

    // ---- painting -------------------------------------------------------

    pub fn paint(&mut self, wm: &WindowManager, compositor: &mut Compositor) -> bool {
        if compositor.width() != self.width || compositor.height() != self.height {
            let (width, height) = (compositor.width(), compositor.height());
            if !compositor.resize_surface(self.surface, width, height) { return false; }
            self.width = width;
            self.height = height;
            self.last_layouts.clear();
        }
        let active = wm.output();
        let mut layouts = Vec::new();
        let mut occupied = Vec::new();
        for output in wm.outputs() {
            let Ok(mut layout) = wm.output_layout(output.id) else { return false; };
            // Moving a floating window changes no pixel of this layer.
            layout.floats.clear();
            let tiled = layout.focused.filter(|id| layout.tiles.iter().any(|tile| tile.id == *id));
            layout.focused = tiled;
            let mut flags = [false; WORKSPACES];
            for (flag, workspace) in flags.iter_mut().zip(output.workspaces.iter()) {
                *flag = workspace.tree.root.is_some() || !workspace.floats.is_empty();
            }
            layouts.push(layout);
            occupied.push(flags);
        }
        if self.last_active != active {
            self.last_active = active;
            self.bar_dirty = true;
            self.popup_dirty = true;
            self.toast_dirty = true;
        }
        let relayout = self.last_layouts != layouts;
        if relayout || self.bar_dirty || self.last_occupied != occupied {
            let Some(surface) = compositor.surface_mut(self.surface) else { return false; };
            if relayout {
                surface.pixels.fill(0);
                for layout in &layouts { paint_boundaries(surface, layout); }
                surface.invalidate_all();
            }
            for (layout, flags) in layouts.iter().zip(&occupied) {
                surface.clear_rect(layout.bar);
                self.paint_bar(surface, layout, flags, layout.bar.x == active.x && layout.bar.y == active.y);
            }
            self.last_layouts = layouts;
            self.last_occupied = occupied;
            self.bar_dirty = false;
        }
        if self.popup_dirty {
            self.popup_dirty = false;
            let (panel, start, context) = (self.panel_rect(), self.start_rect(), self.context_rect());
            if !self.paint_popup(compositor, self.panel, panel, self.panel_open, Self::paint_panel)
                || !self.paint_popup(compositor, self.start, start, self.start_open, Self::paint_start)
                || !self.paint_popup(compositor, self.context, context, self.context_open, Self::paint_context) {
                return false;
            }
        }
        if self.toast_dirty {
            self.toast_dirty = false;
            let open = self.toast.is_some() && !self.panel_open;
            let rect = self.toast_rect();
            if !self.paint_popup(compositor, self.toast_surface, rect, open, Self::paint_toast) { return false; }
        }
        true
    }

    fn paint_popup(&self, compositor: &mut Compositor, id: u32, rect: Rect, open: bool,
        paint: fn(&Self, &mut Surface)) -> bool {
        if open && !compositor.resize_surface(id, rect.width, rect.height) { return false; }
        let Some(surface) = compositor.surface_mut(id) else { return false; };
        surface.visible = open;
        if open {
            surface.x = rect.x;
            surface.y = rect.y;
            surface.clip = rect;
            widgets::sheet(surface, self.popup_radius);
            paint(self, surface);
            surface.invalidate_all();
        }
        true
    }

    fn look(&self, action: PanelAction, on: bool) -> Look {
        if self.power_armed == Some(action) { Look::Armed }
        else if on { Look::Active }
        else if self.hover == Some(action) { Look::Focused }
        else { Look::Normal }
    }

    fn paint_bar(&self, surface: &mut Surface, layout: &OutputLayout, flags: &[bool; WORKSPACES], active: bool) {
        let ui = font::ui();
        let bar = layout.bar;
        surface.fill_rect(bar, tokens::TOPBAR);
        surface.fill_rect(Rect::new(bar.x, bar.bottom() - 1, bar.width, 1), tokens::RULE);
        let pill = |surface: &mut Surface, rect: Rect, open: bool, hover: bool| -> u32 {
            let fill = if open { tokens::PRIMARY } else if hover { tokens::CARD_HIGH } else { tokens::CARD };
            surface.fill_round_rect(rect, rect.height / 2, fill);
            if open { tokens::BASE } else { tokens::PRIMARY }
        };

        let start = START_BUTTON.translate(bar.x, bar.y);
        let ink = pill(surface, start, active && self.start_open, active && self.hover == Some(PanelAction::ToggleStart));
        icons::draw(surface, Icon::Angel, start.x + 9, start.y + 3, 18, ink);
        font::draw(surface, ui, start.x + 33, start.y, "AngelOS", ink);

        for number in 1..=WORKSPACES as u8 {
            let cell = Rect::new(bar.x + WORKSPACE_LEFT + (number as i32 - 1) * WORKSPACE_W, bar.y + 4, WORKSPACE_W, 24);
            if cell.right() > bar.right() - QUICK_W - 16 { break; }
            let current = number == layout.workspace;
            let occupied = flags[number as usize - 1];
            if current {
                surface.fill_round_rect(Rect::new(cell.x + 2, cell.y, 24, 24), 12, tokens::PRIMARY);
            } else if active && self.hover == Some(PanelAction::Workspace(number)) {
                surface.fill_round_rect(Rect::new(cell.x + 2, cell.y, 24, 24), 12, tokens::CARD_HIGH);
            }
            let ink = if current { tokens::BASE } else if occupied { tokens::PRIMARY } else { tokens::DISABLED };
            let label = [b'0' + number];
            widgets::label(surface, font::small(), cell, core::str::from_utf8(&label).unwrap_or("?"), ink);
            if occupied && !current {
                surface.fill_round_rect(Rect::new(cell.x + 12, cell.bottom() - 4, 4, 4), 2, tokens::SECONDARY);
            }
        }

        let middle = bar.x + bar.width / 2;
        let room = middle - CLOCK_HALF - 16 - (bar.x + TITLE_LEFT);
        if active && room > 40 {
            widgets::line(surface, ui, Rect::new(bar.x + TITLE_LEFT, bar.y, room, BAR_HEIGHT - 1),
                &self.status.title, tokens::SECONDARY);
        }

        let gap = if self.status.date.is_empty() { 0 } else { 12 };
        let date_width = ui.text_width(&self.status.date);
        let width = date_width + gap + ui.text_width(&self.status.clock);
        if active && self.hover == Some(PanelAction::Open(AppKind::Calendar)) && !self.start_open {
            surface.fill_round_rect(Rect::new(middle - width / 2 - 12, bar.y + 4, width + 24, 24), 12, tokens::CARD_HIGH);
        }
        let x = middle - width / 2;
        font::draw(surface, ui, x, bar.y + 4, &self.status.date, tokens::SECONDARY);
        font::draw(surface, ui, x + date_width + gap, bar.y + 4, &self.status.clock, tokens::PRIMARY);

        let quick = Rect::new(bar.right() - QUICK_W - MARGIN, bar.y + 4, QUICK_W, 24);
        if quick.x > start.right() + 8 {
            let ink = pill(surface, quick, active && self.panel_open, active && self.hover == Some(PanelAction::Toggle));
            let off = if active && self.panel_open { 0xFF90_9090 } else { tokens::DISABLED };
            font::draw(surface, font::small(), quick.x + 12, quick.y + 3, self.status.layout, ink);
            let sound = if self.status.muted || self.status.volume.is_none() { Icon::Mute } else { Icon::Volume };
            let bell = if self.status.notifications { Icon::Bell } else { Icon::BellOff };
            let icons = [(Icon::Network, self.status.link), (sound, self.status.volume.is_some()),
                (bell, self.status.notifications), (Icon::ChevronDown, true)];
            for (index, (icon, on)) in icons.into_iter().enumerate() {
                icons::draw(surface, icon, quick.x + 36 + index as i32 * 24, quick.y + 4, 16, if on { ink } else { off });
            }
        }
    }

    fn avatar(&self, surface: &mut Surface, x: i32, y: i32, size: i32) {
        surface.fill_round_rect(Rect::new(x, y, size, size), size / 2, tokens::PRIMARY);
        let first = self.status.user.bytes().next().unwrap_or(b'a').to_ascii_uppercase();
        let text = [first];
        widgets::label(surface, font::title(), Rect::new(x, y, size, size),
            core::str::from_utf8(&text).unwrap_or("A"), tokens::BASE);
    }

    fn paint_panel(&self, surface: &mut Surface) {
        let (ui, small) = (font::ui(), font::small());
        let status = &self.status;
        self.avatar(surface, 16, 16, 40);
        font::draw(surface, ui, 68, 14, &status.user, tokens::PRIMARY);
        font::draw(surface, small, 68, 37, &status.uptime, tokens::SECONDARY);
        for control in self.panel_controls() {
            let rect = control.rect;
            let (icon, title, detail, on) = match control.action {
                PanelAction::Open(AppKind::Settings) => {
                    widgets::icon_button(surface, rect, Icon::Settings, "", self.look(control.action, false));
                    continue;
                }
                PanelAction::Open(_) => (Icon::Network, "Network",
                    if status.link { status.address.as_str() } else { "No link" }, status.link),
                PanelAction::Profile => (Icon::Gauge, "Power mode", status.profile, false),
                PanelAction::Notifications => (if status.notifications { Icon::Bell } else { Icon::BellOff },
                    "Alerts", if status.notifications { "On" } else { "Silent" }, status.notifications),
                PanelAction::VolumeMute => (if status.muted { Icon::Mute } else { Icon::Volume }, "Sound",
                    if status.volume.is_none() { "No device" } else if status.muted { "Muted" } else { "On" },
                    status.volume.is_some() && !status.muted),
                PanelAction::VolumeSet(_) => {
                    let row = Rect::new(16, rect.y, PANEL_W - 32, rect.height);
                    let icon = if status.muted { Icon::Mute } else { Icon::Volume };
                    icons::centred(surface, icon, Rect::new(row.x, row.y, 40, row.height), 20, tokens::SECONDARY);
                    let level = status.volume.unwrap_or(0) as i32;
                    widgets::slider(surface, rect, level, status.volume.is_some() && !status.muted);
                    let text = status.volume.map_or(String::from("--"), |volume| format!("{}%", volume));
                    font::draw_right(surface, ui, PANEL_W - 20, rect.y + 8, &text, tokens::SECONDARY);
                    continue;
                }
                PanelAction::ClearNotes => {
                    widgets::card(surface, rect, self.look(control.action, false));
                    widgets::label(surface, small, rect, "Clear", tokens::SECONDARY);
                    continue;
                }
                PanelAction::Logout | PanelAction::Reboot | PanelAction::Shutdown => {
                    let armed = self.power_armed == Some(control.action);
                    let (icon, label) = power_label(control.action);
                    widgets::icon_button(surface, rect, icon, if armed { "Sure?" } else { label },
                        self.look(control.action, false));
                    continue;
                }
                _ => continue,
            };
            let look = self.look(control.action, on);
            widgets::card(surface, rect, look);
            icons::draw(surface, icon, rect.x + 14, rect.y + 20, 20, look.ink());
            let text = Rect::new(rect.x + 46, rect.y + 8, rect.width - 54, 24);
            widgets::line(surface, ui, text, title, look.ink());
            widgets::line(surface, small, Rect::new(text.x, rect.y + 32, text.width, 18), detail, look.quiet_ink());
        }
        font::draw(surface, small, 20, 279, "Notifications", tokens::SECONDARY);
        let list = Rect::new(16, 306, PANEL_W - 32, NOTES as i32 * 32 + 8);
        widgets::card(surface, list, Look::Normal);
        if status.notes[0].is_none() {
            widgets::label(surface, small, list, "Nothing new", tokens::DISABLED);
        }
        for (index, note) in status.notes.iter().flatten().enumerate() {
            let y = list.y + 4 + index as i32 * 32;
            icons::draw(surface, Icon::Info, list.x + 12, y + 8, 16, tokens::SECONDARY);
            widgets::line(surface, small, Rect::new(list.x + 38, y, list.width - 50, 32), note, tokens::PRIMARY);
        }
    }

    fn paint_start(&self, surface: &mut Surface) {
        let (ui, small) = (font::ui(), font::small());
        widgets::field(surface, Rect::new(16, 16, START_W - 32, 40), Some(Icon::Search),
            &self.query, "Search apps", true);
        let results = self.results();
        if results.is_empty() {
            widgets::label(surface, ui, Rect::new(0, 72, START_W, 200), "No app matches", tokens::DISABLED);
        }
        surface.fill_rect(Rect::new(16, START_H - 62, START_W - 32, 1), tokens::GRID);
        self.avatar(surface, 16, START_H - 50, 36);
        font::draw(surface, ui, 64, START_H - 53, &self.status.user, tokens::PRIMARY);
        font::draw(surface, small, 64, START_H - 31, &self.status.uptime, tokens::SECONDARY);
        for control in self.start_controls() {
            match control.action {
                PanelAction::Open(kind) => {
                    let rect = control.rect;
                    let chosen = results.get(self.selected) == Some(&kind);
                    if chosen { widgets::card(surface, rect, Look::Focused); }
                    let plate = Rect::new(rect.x + (rect.width - 52) / 2, rect.y + 12, 52, 52);
                    surface.fill_round_rect(plate, 14, if chosen { tokens::PRIMARY } else { tokens::CARD_HIGH });
                    icons::centred(surface, kind.icon(), plate, 28, if chosen { tokens::BASE } else { tokens::PRIMARY });
                    widgets::label(surface, ui, Rect::new(rect.x, rect.y + 70, rect.width, 28), kind.title(), tokens::PRIMARY);
                }
                action => {
                    let (icon, _) = power_label(action);
                    widgets::icon_button(surface, control.rect, icon, "", self.look(action, false));
                }
            }
        }
        if let Some(action) = self.power_armed {
            let (_, label) = power_label(action);
            font::draw_right(surface, small, START_W - 156, START_H - 41,
                &format!("{}: click again", label), tokens::PRIMARY);
        }
    }

    fn paint_context(&self, surface: &mut Surface) {
        for (index, control) in self.context_controls().into_iter().enumerate() {
            let rect = control.rect;
            let (icon, label) = match control.action {
                PanelAction::Open(AppKind::Terminal) => (Icon::Terminal, "Open terminal"),
                PanelAction::Open(AppKind::Files) => (Icon::Folder, "Open files"),
                PanelAction::ToggleFloat => (Icon::Float, "Float or tile window"),
                PanelAction::CloseWindow => (Icon::Close, "Close window"),
                PanelAction::NextWallpaper => (Icon::Image, "Next wallpaper"),
                _ => (Icon::Settings, "Settings"),
            };
            if index > 0 && index % 2 == 0 {
                surface.fill_rect(Rect::new(16, rect.y - 5, CONTEXT_W - 32, 1), tokens::GRID);
            }
            if self.hover == Some(control.action) {
                surface.fill_round_rect(rect, 8, tokens::CARD_HIGH);
            }
            icons::draw(surface, icon, rect.x + 10, rect.y + 9, 16, tokens::SECONDARY);
            widgets::line(surface, font::ui(), Rect::new(rect.x + 38, rect.y, rect.width - 46, rect.height),
                label, tokens::PRIMARY);
        }
    }

    fn paint_toast(&self, surface: &mut Surface) {
        let plate = Rect::new(10, 10, 36, 36);
        surface.fill_round_rect(plate, 18, tokens::CARD_HIGH);
        match self.toast {
            Some(Toast::Volume(level, muted)) => {
                icons::centred(surface, if muted { Icon::Mute } else { Icon::Volume }, plate, 20, tokens::PRIMARY);
                widgets::meter(surface, Rect::new(62, 25, TOAST_W - 62 - 66, 6), if muted { 0 } else { level as u64 }, 100);
                let text = if muted { String::from("Muted") } else { format!("{}%", level) };
                font::draw_right(surface, font::ui(), TOAST_W - 14, 16, &text, tokens::PRIMARY);
            }
            Some(Toast::Message(text)) => {
                icons::centred(surface, Icon::Bell, plate, 20, tokens::PRIMARY);
                widgets::line(surface, font::ui(), Rect::new(60, 0, TOAST_W - 74, TOAST_H), text, tokens::PRIMARY);
            }
            None => {}
        }
    }

    pub fn remove(self, compositor: &mut Compositor) {
        for id in [self.toast_surface, self.context, self.start, self.panel, self.surface] {
            compositor.remove_surface(id);
        }
    }
}

fn power_label(action: PanelAction) -> (Icon, &'static str) {
    match action {
        PanelAction::Logout => (Icon::Logout, "Log out"),
        PanelAction::Reboot => (Icon::Restart, "Restart"),
        _ => (Icon::Power, "Power off"),
    }
}

fn paint_boundaries(surface: &mut Surface, layout: &OutputLayout) {
    for (index, left) in layout.tiles.iter().enumerate() {
        for right in layout.tiles.iter().skip(index + 1) {
            if layout.focused == Some(left.id) || layout.focused == Some(right.id) { continue; }
            let overlap_y = left.rect.y.max(right.rect.y);
            let end_y = left.rect.bottom().min(right.rect.bottom());
            if end_y > overlap_y && left.rect.right() == right.rect.x {
                surface.fill_rect(Rect::new(right.rect.x, overlap_y, 1, end_y - overlap_y),
                    tokens::INACTIVE_BORDER);
            } else if end_y > overlap_y && right.rect.right() == left.rect.x {
                surface.fill_rect(Rect::new(left.rect.x, overlap_y, 1, end_y - overlap_y),
                    tokens::INACTIVE_BORDER);
            }
            let overlap_x = left.rect.x.max(right.rect.x);
            let end_x = left.rect.right().min(right.rect.right());
            if end_x > overlap_x && left.rect.bottom() == right.rect.y {
                surface.fill_rect(Rect::new(overlap_x, right.rect.y, end_x - overlap_x, 1),
                    tokens::INACTIVE_BORDER);
            } else if end_x > overlap_x && right.rect.bottom() == left.rect.y {
                surface.fill_rect(Rect::new(overlap_x, left.rect.y, end_x - overlap_x, 1),
                    tokens::INACTIVE_BORDER);
            }
        }
    }
    if let Some(id) = layout.focused {
        if let Some(tile) = layout.tiles.iter().find(|tile| tile.id == id) {
            let rect = tile.rect;
            surface.fill_rect(Rect::new(rect.x, rect.y, rect.width, 1), tokens::FOCUS);
            surface.fill_rect(Rect::new(rect.x, rect.bottom() - 1, rect.width, 1), tokens::FOCUS);
            surface.fill_rect(Rect::new(rect.x, rect.y, 1, rect.height), tokens::FOCUS);
            surface.fill_rect(Rect::new(rect.right() - 1, rect.y, 1, rect.height), tokens::FOCUS);
        }
    }
}
