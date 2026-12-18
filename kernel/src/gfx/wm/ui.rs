use alloc::{format, vec::Vec};

use super::{OutputLayout, WindowManager, WORKSPACES};
use crate::gfx::font::{self, Font};
use crate::gfx::{tokens, Compositor, Rect, Surface, OPAQUE};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    Toggle, Profile, VolumeDown, VolumeUp, VolumeSet(u8), VolumeMute,
    Notifications, Shutdown, Reboot, Logout, Dismiss,
    ToggleStart, OpenTerminal, OpenFiles, OpenSettings, CloseWindow,
}

const BAR_Z: i32 = i32::MAX - 2;
const BAR_HEIGHT: i32 = 32;
const POPUP_W: i32 = 360;
const POPUP_H: i32 = 344;
const POPUP_TOP: i32 = 40;
const START_W: i32 = 236;
const START_H: i32 = 208;
const START_LEFT: i32 = 8;
const START_TOP: i32 = 36;
const CONTEXT_W: i32 = 224;
const CONTEXT_H: i32 = 148;
const START_BUTTON_LEFT: i32 = 160;
const START_BUTTON_W: i32 = 96;
const QUICK_BUTTON_W: i32 = 132;
const CARD_TITLE: i32 = 12;
const SECTION_LABEL: i32 = 64;
const PERF_TOP: i32 = 86;
const VOLUME_TOP: i32 = 136;
const NOTIFY_TOP: i32 = 206;
const POWER_LABEL: i32 = 262;
const POWER_TOP: i32 = 282;
const POWER_H: i32 = 44;
const START_HEADER: i32 = 64;
const START_ROW: i32 = 34;
const CONTEXT_ROW: i32 = 32;

pub struct OutputUi {
    surface: u32,
    popup: u32,
    start: u32,
    context: u32,
    width: i32,
    height: i32,
    last_layouts: Vec<OutputLayout>,
    last_occupied: Vec<[bool; WORKSPACES]>,
    last_active: Rect,
    last_active_output: u8,
    clock: [u8; 5],
    panel_open: bool,
    start_open: bool,
    context_open: bool,
    context_pos: (i32, i32),
    profile: &'static str,
    volume: Option<u8>,
    muted: bool,
    notifications: bool,
    notification: Option<&'static str>,
    power_armed: Option<PanelAction>,
    popup_radius: i32,
}

impl OutputUi {
    pub fn new(compositor: &mut Compositor) -> Option<Self> {
        let width = compositor.width();
        let height = compositor.height();
        let surface = compositor.add_surface(width, height)?;
        let popup_w = POPUP_W.min(width - 16).max(120);
        let popup_h = POPUP_H.min((height - POPUP_TOP - 4).max(120));
        let start_w = START_W.min(width - 16).max(120);
        let start_h = START_H.min((height - START_TOP - 4).max(120));
        let Some(popup) = compositor.add_surface(popup_w, popup_h) else {
            compositor.remove_surface(surface);
            return None;
        };
        let Some(start) = compositor.add_surface(start_w, start_h) else {
            compositor.remove_surface(popup);
            compositor.remove_surface(surface);
            return None;
        };
        let Some(context) = compositor.add_surface(CONTEXT_W, CONTEXT_H) else {
            compositor.remove_surface(start);
            compositor.remove_surface(popup);
            compositor.remove_surface(surface);
            return None;
        };
        if let Some(layer) = compositor.surface_mut(surface) {
            layer.z = BAR_Z;
            layer.opacity = OPAQUE;
        }
        for (id, top) in [(popup, POPUP_TOP), (start, START_TOP)] {
            if let Some(layer) = compositor.surface_mut(id) {
                layer.y = top;
                layer.z = i32::MAX - 1;
                layer.visible = false;
                layer.shadow = true;
                layer.set_blur_radius(tokens::BLUR_RADIUS);
            }
        }
        if let Some(layer) = compositor.surface_mut(context) {
            layer.z = i32::MAX - 1;
            layer.visible = false;
            layer.shadow = true;
            layer.set_blur_radius(tokens::BLUR_RADIUS);
        }
        Some(Self {
            surface, popup, start, context, width, height,
            last_layouts: Vec::new(), last_occupied: Vec::new(),
            last_active: Rect::new(0, 0, width, height), last_active_output: 0,
            clock: *b"--:--", panel_open: false, start_open: false, context_open: false,
            context_pos: (0, 0),
            profile: "max", volume: None, muted: false, notifications: true, notification: None,
            power_armed: None, popup_radius: tokens::POPUP_RADIUS,
        })
    }

    pub fn surface(&self) -> u32 { self.surface }

    pub fn panel_open(&self) -> bool { self.panel_open }
    pub fn start_open(&self) -> bool { self.start_open }
    pub fn context_open(&self) -> bool { self.context_open }

    pub fn set_clock(&mut self, clock: [u8; 5]) {
        if self.clock != clock { self.clock = clock; self.last_layouts.clear(); }
    }

    pub fn set_quick_state(&mut self, profile: &'static str, volume: Option<u8>, muted: bool, notifications: bool) {
        if self.profile != profile || self.volume != volume || self.muted != muted || self.notifications != notifications {
            self.profile = profile; self.volume = volume; self.muted = muted;
            self.notifications = notifications;
            self.last_layouts.clear();
        }
    }

    pub fn set_notification(&mut self, notification: Option<&'static str>) {
        if self.notification != notification { self.notification = notification; self.last_layouts.clear(); }
    }

    pub fn set_power_armed(&mut self, action: Option<PanelAction>) {
        if self.power_armed != action { self.power_armed = action; self.last_layouts.clear(); }
    }

    pub fn set_popup_radius(&mut self, radius: i32) {
        let radius = radius.clamp(0, tokens::POPUP_RADIUS);
        if self.popup_radius != radius { self.popup_radius = radius; self.last_layouts.clear(); }
    }

    fn popup_rect(&self) -> Rect {
        let x = (self.last_active.right() - POPUP_W - 8).max(self.last_active.x + 4);
        let y = self.last_active.y + POPUP_TOP;
        let w = POPUP_W.min((self.last_active.right() - 8 - x).max(120));
        let h = POPUP_H.min((self.last_active.bottom() - y - 4).max(120));
        Rect::new(x, y, w, h)
    }

    fn start_rect(&self) -> Rect {
        let x = self.last_active.x + START_LEFT;
        let y = self.last_active.y + START_TOP;
        let w = START_W.min((self.last_active.right() - 8 - x).max(120));
        let h = START_H.min((self.last_active.bottom() - y - 4).max(120));
        Rect::new(x, y, w, h)
    }

    fn context_rect(&self) -> Rect {
        Rect::new(self.context_pos.0, self.context_pos.1, CONTEXT_W, CONTEXT_H)
    }

    pub fn action_at(&self, x: i32, y: i32) -> Option<PanelAction> {
        let active = self.last_active;
        let local_x = x - active.x;
        let local_y = y - active.y;
        // The two top-bar buttons keep their toggle behaviour while a popup
        // is open, so a second click on the same pill closes it.
        if local_y >= 0 && local_y < BAR_HEIGHT {
            if local_x >= active.width - QUICK_BUTTON_W - 8 {
                return Some(PanelAction::Toggle);
            }
            if active.width >= START_BUTTON_LEFT + START_BUTTON_W + QUICK_BUTTON_W + 8
                && local_x >= START_BUTTON_LEFT && local_x < START_BUTTON_LEFT + START_BUTTON_W
            {
                return Some(PanelAction::ToggleStart);
            }
        }
        // A click outside every popup dismisses the open menus.
        if self.panel_open {
            let rect = self.popup_rect();
            if rect.contains(x, y) {
                return Some(self.panel_action(rect, x, y));
            }
            return Some(PanelAction::Dismiss);
        }
        if self.start_open {
            let rect = self.start_rect();
            if rect.contains(x, y) {
                let row = (y - rect.y - START_HEADER) / START_ROW;
                return Some(match row {
                    0 => PanelAction::OpenTerminal,
                    1 => PanelAction::OpenFiles,
                    2 => PanelAction::OpenSettings,
                    3 => PanelAction::CloseWindow,
                    _ => PanelAction::Dismiss,
                });
            }
            return Some(PanelAction::Dismiss);
        }
        if self.context_open {
            let rect = self.context_rect();
            if rect.contains(x, y) {
                let row = (y - rect.y - 8) / CONTEXT_ROW;
                return Some(match row {
                    0 => PanelAction::OpenTerminal,
                    1 => PanelAction::OpenFiles,
                    2 => PanelAction::OpenSettings,
                    3 => PanelAction::CloseWindow,
                    _ => PanelAction::Dismiss,
                });
            }
            return Some(PanelAction::Dismiss);
        }
        None
    }

    fn panel_action(&self, rect: Rect, x: i32, y: i32) -> PanelAction {
        let local_y = y - rect.y;
        let local_x = x - rect.x;
        if local_y >= PERF_TOP && local_y < PERF_TOP + 44 {
            return PanelAction::Profile;
        }
        if local_y >= VOLUME_TOP && local_y < VOLUME_TOP + 64 {
            if local_y < VOLUME_TOP + 36 {
                if local_x >= rect.width - 152 && local_x < rect.width - 96 {
                    return PanelAction::VolumeMute;
                }
                if local_x >= rect.width - 92 && local_x < rect.width - 52 {
                    return PanelAction::VolumeDown;
                }
                if local_x >= rect.width - 48 {
                    return PanelAction::VolumeUp;
                }
                return PanelAction::Dismiss;
            }
            // The slider track spans x = 28..width-28. A click sets the level
            // to the nearest percent under the pointer.
            let track_x = 28;
            let track_w = (rect.width - 56).max(1);
            let percent = (((local_x - track_x) * 100) / track_w).clamp(0, 100) as u8;
            return PanelAction::VolumeSet(percent);
        }
        if local_y >= NOTIFY_TOP && local_y < NOTIFY_TOP + 44 {
            return PanelAction::Notifications;
        }
        if local_y >= POWER_TOP && local_y < POWER_TOP + POWER_H {
            let gap = 8;
            let button = (rect.width - 32 - 2 * gap) / 3;
            if local_x >= 16 && local_x < 16 + button {
                return PanelAction::Shutdown;
            }
            if local_x >= 16 + button + gap && local_x < 16 + 2 * button + gap {
                return PanelAction::Reboot;
            }
            if local_x >= 16 + 2 * (button + gap) {
                return PanelAction::Logout;
            }
        }
        PanelAction::Dismiss
    }

    pub fn toggle_panel(&mut self) {
        self.panel_open = !self.panel_open;
        self.start_open = false;
        self.context_open = false;
        self.last_layouts.clear();
    }
    pub fn close_panel(&mut self) {
        if self.panel_open || self.start_open || self.context_open {
            self.panel_open = false;
            self.start_open = false;
            self.context_open = false;
            self.last_layouts.clear();
        }
    }
    pub fn toggle_start(&mut self) {
        self.start_open = !self.start_open;
        self.panel_open = false;
        self.context_open = false;
        self.last_layouts.clear();
    }
    /// Open the desktop context menu at a screen position inside the active output.
    pub fn open_context(&mut self, x: i32, y: i32) {
        let active = self.last_active;
        let x = x.clamp(active.x + 4, (active.right() - CONTEXT_W - 4).max(active.x + 4));
        let y = y.clamp(active.y + BAR_HEIGHT + 4, (active.bottom() - CONTEXT_H - 4).max(active.y + BAR_HEIGHT + 4));
        self.context_pos = (x, y);
        self.context_open = true;
        self.panel_open = false;
        self.start_open = false;
        self.last_layouts.clear();
    }

    pub fn paint(&mut self, wm: &WindowManager, compositor: &mut Compositor) -> bool {
        if compositor.width() != self.width || compositor.height() != self.height {
            let width = compositor.width();
            let height = compositor.height();
            if !compositor.resize_surface(self.surface, width, height) { return false; }
            if let Some(layer) = compositor.surface_mut(self.surface) {
                layer.z = BAR_Z;
                layer.opacity = OPAQUE;
            }
            self.width = width;
            self.height = height;
            self.last_layouts.clear();
            self.last_occupied.clear();
        }
        let active = wm.output();
        let active_output = wm.active_output();
        let mut layouts = Vec::new();
        let mut occupied = Vec::new();
        for output in wm.outputs() {
            let Ok(layout) = wm.output_layout(output.id) else { return false; };
            let mut flags = [false; WORKSPACES];
            for index in 0..WORKSPACES {
                let workspace = output.workspaces[index].clone();
                flags[index] = workspace.tree.root.is_some() || !workspace.floats.is_empty();
            }
            layouts.push(layout);
            occupied.push(flags);
        }
        if self.last_layouts == layouts && self.last_occupied == occupied
            && self.last_active == active && self.last_active_output == active_output {
            return true;
        }
        let popup_rect = self.popup_rect();
        let start_rect = self.start_rect();
        let popup_resized = compositor.surface(self.popup)
            .map_or(true, |layer| layer.width != popup_rect.width || layer.height != popup_rect.height);
        if popup_resized && !compositor.resize_surface(self.popup, popup_rect.width, popup_rect.height) {
            return false;
        }
        let start_resized = compositor.surface(self.start)
            .map_or(true, |layer| layer.width != start_rect.width || layer.height != start_rect.height);
        if start_resized && !compositor.resize_surface(self.start, start_rect.width, start_rect.height) {
            return false;
        }
        let Some(surface) = compositor.surface_mut(self.surface) else { return false; };
        surface.pixels.fill(0);
        for (layout_index, layout) in layouts.iter().enumerate() {
            paint_bar(surface, layout, &occupied[layout_index], &self.clock,
                active, self.start_open, self.panel_open);
            paint_boundaries(surface, layout);
        }
        surface.invalidate_all();
        let hidden = Rect::new(0, 0, 0, 0);
        self.paint_popup(compositor, self.popup, popup_rect, self.panel_open, |surface| {
            self.paint_panel(surface);
        });
        self.paint_popup(compositor, self.start, start_rect, self.start_open, |surface| {
            self.paint_start(surface);
        });
        let context_rect = self.context_rect();
        self.paint_popup(compositor, self.context, context_rect, self.context_open, |surface| {
            self.paint_context(surface);
        });
        let _ = hidden;
        self.last_layouts = layouts;
        self.last_occupied = occupied;
        self.last_active = active;
        self.last_active_output = active_output;
        true
    }

    fn paint_popup<F: FnOnce(&mut Surface)>(
        &self,
        compositor: &mut Compositor,
        id: u32,
        rect: Rect,
        open: bool,
        paint: F,
    ) {
        let Some(surface) = compositor.surface_mut(id) else { return; };
        surface.x = rect.x;
        surface.y = rect.y;
        surface.clip = rect;
        surface.z = i32::MAX - 1;
        surface.visible = open;
        surface.shadow = true;
        surface.set_blur_radius(tokens::BLUR_RADIUS);
        if open {
            surface.pixels.fill(0);
            paint(surface);
            surface.invalidate_all();
        }
    }

    fn paint_shell(&self, surface: &mut Surface) {
        let w = surface.width;
        let h = surface.height;
        surface.fill_round_rect(Rect::new(0, 0, w, h), self.popup_radius, tokens::INACTIVE_BORDER);
        surface.clear_rect(Rect::new(1, 1, w - 2, h - 2));
        surface.fill_round_rect(Rect::new(1, 1, w - 2, h - 2),
            (self.popup_radius - 1).max(0), tokens::GLASS_TINT);
    }

    fn paint_panel(&self, surface: &mut Surface) {
        let ui = font::ui();
        let w = surface.width;
        self.paint_shell(surface);
        font::draw(surface, ui, 16, CARD_TITLE, "Quick settings", tokens::PRIMARY);
        font::draw(surface, ui, 16, CARD_TITLE + font::UI_LINE + 1, "System controls", tokens::DISABLED);
        paint_section(surface, ui, 16, SECTION_LABEL, "SYSTEM");

        // Performance row.
        paint_card(surface, 16, PERF_TOP, w - 32, 44, false);
        font::draw(surface, ui, 28, PERF_TOP + 11, "Performance", tokens::PRIMARY);
        paint_value_pill(surface, ui, 16, PERF_TOP, w - 32, 44, self.profile);

        // Volume row with the slider underneath the label.
        paint_card(surface, 16, VOLUME_TOP, w - 32, 64, false);
        font::draw(surface, ui, 28, VOLUME_TOP + 8, "Volume", tokens::PRIMARY);
        if self.muted {
            font::draw_right(surface, ui, w - 160, VOLUME_TOP + 8, "Muted", tokens::PRIMARY);
        } else if let Some(volume) = self.volume {
            let text = format!("{}%", volume);
            font::draw_right(surface, ui, w - 160, VOLUME_TOP + 8, &text, tokens::SECONDARY);
        } else {
            font::draw_right(surface, ui, w - 160, VOLUME_TOP + 8, "Audio off", tokens::DISABLED);
        }
        paint_step_button(surface, ui, w - 152, VOLUME_TOP + 4, 56, 28, "Mute", self.muted);
        paint_step_button(surface, ui, w - 92, VOLUME_TOP + 4, 40, 28, "-", false);
        paint_step_button(surface, ui, w - 48, VOLUME_TOP + 4, 40, 28, "+", false);
        let track = Rect::new(28, VOLUME_TOP + 46, (w - 56).max(1), 4);
        surface.fill_round_rect(track, 2, tokens::RULE);
        if let Some(volume) = self.volume {
            let fill = if self.muted { 0 } else { (track.width * volume as i32 / 100).max(0) };
            if fill > 0 {
                surface.fill_round_rect(Rect::new(track.x, track.y, fill, track.height), 2, tokens::PRIMARY);
            }
            let knob_x = track.x + (track.width * volume as i32 / 100 - 4).clamp(0, track.width - 8);
            surface.fill_round_rect(Rect::new(knob_x, track.y - 4, 8, 12), 4,
                if self.muted { tokens::DISABLED } else { tokens::PRIMARY });
        }

        // Notifications switch.
        paint_card(surface, 16, NOTIFY_TOP, w - 32, 44, false);
        font::draw(surface, ui, 28, NOTIFY_TOP + 11, "Notifications", tokens::PRIMARY);
        paint_toggle(surface, ui, 16, NOTIFY_TOP, w - 32, 44, self.notifications);

        paint_section(surface, ui, 16, POWER_LABEL, "POWER");
        let gap = 8;
        let button = (w - 32 - 2 * gap) / 3;
        let labels = [
            (PanelAction::Shutdown, if self.power_armed == Some(PanelAction::Shutdown) { "Confirm off" } else { "Power off" }),
            (PanelAction::Reboot, if self.power_armed == Some(PanelAction::Reboot) { "Confirm" } else { "Restart" }),
            (PanelAction::Logout, "Log out"),
        ];
        for (index, (action, label)) in labels.iter().enumerate() {
            let x = 16 + index as i32 * (button + gap);
            let armed = self.power_armed == Some(*action);
            paint_card(surface, x, POWER_TOP, button, POWER_H, armed);
            font::draw_centred(surface, ui, x, x + button, POWER_TOP + (POWER_H - ui.height) / 2 + 1,
                label, if armed { tokens::PRIMARY } else { tokens::SECONDARY });
        }
        if let Some(message) = self.notification {
            let y = POWER_TOP + POWER_H + 12;
            if y + ui.height < surface.height {
                font::draw(surface, ui, 16, y, message, tokens::SECONDARY);
            }
        }
    }

    fn paint_start(&self, surface: &mut Surface) {
        let ui = font::ui();
        let w = surface.width;
        self.paint_shell(surface);
        font::draw(surface, ui, 16, 12, "AngelOS", tokens::PRIMARY);
        font::draw(surface, ui, 16, 12 + font::UI_LINE, "Applications and windows", tokens::DISABLED);
        let entries: [(&str, &str); 4] = [
            (">", "Terminal"),
            ("[]", "Files"),
            ("*", "Settings"),
            ("x", "Close window"),
        ];
        for (index, (icon, label)) in entries.iter().enumerate() {
            let y = START_HEADER + index as i32 * START_ROW;
            if y + 28 > surface.height { break; }
            paint_card(surface, 8, y, w - 16, 28, false);
            surface.fill_round_rect(Rect::new(14, y + 6, 16, 16), 4, tokens::RULE);
            font::draw_centred(surface, ui, 14, 30, y + 4, icon, tokens::SECONDARY);
            font::draw(surface, ui, 40, y + 4, label, tokens::PRIMARY);
        }
    }

    fn paint_context(&self, surface: &mut Surface) {
        let ui = font::ui();
        let w = surface.width;
        self.paint_shell(surface);
        let entries = ["Open terminal", "Open files", "Settings", "Close window"];
        for (index, label) in entries.iter().enumerate() {
            let y = 8 + index as i32 * CONTEXT_ROW;
            if y + 26 > surface.height { break; }
            if index == 2 {
                surface.fill_rect(Rect::new(8, y - 1, w - 16, 1), tokens::RULE);
            }
            paint_card(surface, 6, y, w - 12, 26, false);
            font::draw(surface, ui, 16, y + 3, label, tokens::PRIMARY);
        }
    }

    pub fn remove(self, compositor: &mut Compositor) {
        compositor.remove_surface(self.context);
        compositor.remove_surface(self.start);
        compositor.remove_surface(self.popup);
        compositor.remove_surface(self.surface);
    }
}

fn paint_bar(
    surface: &mut Surface,
    layout: &OutputLayout,
    flags: &[bool; WORKSPACES],
    clock: &[u8; 5],
    active: Rect,
    start_open: bool,
    panel_open: bool,
) {
    let ui = font::ui();
    let bar = layout.bar;
    surface.fill_rect(bar, tokens::TOPBAR);
    surface.fill_rect(Rect::new(bar.x, bar.bottom() - 1, bar.width, 1), tokens::RULE);
    for number in 1..=WORKSPACES {
        let x = bar.x + 8 + (number as i32 - 1) * 28;
        if x + 28 > bar.right() { break; }
        let occupied = flags[number - 1];
        let ink = if number as u8 == layout.workspace { tokens::PRIMARY }
            else if occupied { tokens::SECONDARY } else { tokens::DISABLED };
        if number as u8 == layout.workspace {
            surface.fill_round_rect(Rect::new(x + 2, bar.y + 4, 24, 23), 6, tokens::SELECTION);
        }
        let label = [b'1' + (number as u8 - 1)];
        let text = core::str::from_utf8(&label).unwrap_or("1");
        font::draw_centred(surface, ui, x, x + 28, bar.y + 8, text, ink);
        if occupied {
            surface.fill_round_rect(Rect::new(x + 12, bar.y + 25, 4, 4), 2, ink);
        }
        if number as u8 == layout.workspace {
            surface.fill_rect(Rect::new(x, bar.y + 30, 28, 2), tokens::FOCUS);
        }
    }
    // Start button, kept clear of the workspace strip that tests probe.
    if bar.width >= START_BUTTON_LEFT + START_BUTTON_W + QUICK_BUTTON_W + 16 {
        let pill = Rect::new(active.x + START_BUTTON_LEFT, bar.y + 4, START_BUTTON_W, 24);
        surface.fill_round_rect(pill, 7,
            if start_open { tokens::FOCUS } else { tokens::SELECTION });
        let ink = if start_open { tokens::BASE } else { tokens::PRIMARY };
        font::draw(surface, ui, pill.x + 10, pill.y + 2, "AngelOS", ink);
    }
    let clock_text = core::str::from_utf8(clock).unwrap_or("--:--");
    let clock_width = ui.text_width(clock_text);
    font::draw(surface, ui, bar.x + (bar.width - clock_width) / 2, bar.y + 6, clock_text, tokens::PRIMARY);
    // GNOME-style status pill on the right: volume bars, notification dot, label.
    let pill = Rect::new(bar.right() - QUICK_BUTTON_W - 8, bar.y + 4, QUICK_BUTTON_W, 24);
    if pill.x > bar.x + START_BUTTON_LEFT + START_BUTTON_W + 8 {
        surface.fill_round_rect(pill, 7,
            if panel_open { tokens::FOCUS } else { tokens::SELECTION });
        let ink = if panel_open { tokens::BASE } else { tokens::PRIMARY };
        for (index, height) in [5, 9, 13].iter().enumerate() {
            surface.fill_round_rect(
                Rect::new(pill.x + 10 + index as i32 * 4, pill.y + 17 - height, 3, *height),
                1, ink);
        }
        surface.fill_round_rect(Rect::new(pill.x + 27, pill.y + 17, 4, 4), 2, ink);
        font::draw(surface, ui, pill.x + 38, pill.y + 2, "Quick", ink);
        // Small chevron pointing down.
        let cx = pill.right() - 16;
        let cy = pill.y + 11;
        surface.fill_rect(Rect::new(cx, cy, 2, 2), ink);
        surface.fill_rect(Rect::new(cx + 2, cy + 2, 2, 2), ink);
        surface.fill_rect(Rect::new(cx + 4, cy, 2, 2), ink);
        surface.fill_rect(Rect::new(cx - 2, cy - 2, 2, 2), ink);
        surface.fill_rect(Rect::new(cx + 6, cy - 2, 2, 2), ink);
    }
}

fn paint_card(surface: &mut Surface, x: i32, y: i32, w: i32, h: i32, armed: bool) {
    surface.fill_round_rect(Rect::new(x, y, w, h), 8,
        if armed { tokens::FOCUS } else { tokens::SELECTION });
    if armed {
        surface.fill_round_rect(Rect::new(x + 1, y + 1, w - 2, h - 2), 7, tokens::SELECTION);
    }
}

fn paint_section(surface: &mut Surface, ui: Font, x: i32, y: i32, label: &str) {
    font::draw(surface, ui, x, y, label, tokens::DISABLED);
}

fn paint_value_pill(surface: &mut Surface, ui: Font, x: i32, y: i32, w: i32, h: i32, value: &str) {
    let text_w = ui.text_width(value);
    let pill_w = text_w + 20;
    let pill = Rect::new(x + w - pill_w - 10, y + (h - 26) / 2, pill_w, 26);
    surface.fill_round_rect(pill, 13, tokens::RULE);
    font::draw(surface, ui, pill.x + 10, pill.y + 2, value, tokens::SECONDARY);
}

fn paint_toggle(surface: &mut Surface, ui: Font, x: i32, y: i32, w: i32, h: i32, on: bool) {
    let label = if on { "On" } else { "Off" };
    let pill_w = 52;
    let pill = Rect::new(x + w - pill_w - 10, y + (h - 26) / 2, pill_w, 26);
    surface.fill_round_rect(pill, 13, tokens::RULE);
    let knob_x = if on { pill.x + pill.width - 16 } else { pill.x + 4 };
    surface.fill_round_rect(Rect::new(knob_x, pill.y + 5, 16, 16), 8, tokens::PRIMARY);
    font::draw(surface, ui, pill.x + 8, pill.y + 2, label,
        if on { tokens::PRIMARY } else { tokens::SECONDARY });
}

fn paint_step_button(surface: &mut Surface, ui: Font, x: i32, y: i32, w: i32, h: i32, label: &str, armed: bool) {
    paint_card(surface, x, y, w, h, armed);
    font::draw_centred(surface, ui, x, x + w, y + (h - ui.height) / 2 + 1, label, tokens::PRIMARY);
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
