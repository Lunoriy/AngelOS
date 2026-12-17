use super::{OutputLayout, WindowManager, WORKSPACES};
use crate::gfx::{tokens, Compositor, Rect, OPAQUE};

#[path = "../../terminal/font8x16.rs"]
mod font;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction { Toggle, Profile, VolumeDown, VolumeUp, Notifications, Shutdown, Reboot, Logout, Dismiss }

const BAR_Z: i32 = i32::MAX - 2;
const DIGITS: [u8; 9 * 5] = [
    0b010, 0b110, 0b010, 0b010, 0b111,
    0b111, 0b001, 0b111, 0b100, 0b111,
    0b111, 0b001, 0b111, 0b001, 0b111,
    0b101, 0b101, 0b111, 0b001, 0b001,
    0b111, 0b100, 0b111, 0b001, 0b111,
    0b111, 0b100, 0b111, 0b101, 0b111,
    0b111, 0b001, 0b010, 0b010, 0b010,
    0b111, 0b101, 0b111, 0b101, 0b111,
    0b111, 0b101, 0b111, 0b001, 0b111,
];

pub struct OutputUi {
    surface: u32,
    popup: u32,
    width: i32,
    height: i32,
    last_layout: Option<OutputLayout>,
    last_occupied: [bool; WORKSPACES],
    clock: [u8; 5],
    panel_open: bool,
    profile: &'static str,
    volume: Option<u8>,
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
        let popup_width = (width - 8 - (width - 296).max(0)).max(1);
        let popup_height = (height - 36).min(312).max(1);
        let Some(popup) = compositor.add_surface(popup_width, popup_height) else {
            compositor.remove_surface(surface);
            return None;
        };
        if let Some(layer) = compositor.surface_mut(surface) {
            layer.z = BAR_Z;
            layer.opacity = OPAQUE;
        }
        if let Some(layer) = compositor.surface_mut(popup) {
            layer.x = (width - 296).max(0);
            layer.y = 36;
            layer.clip = Rect::new(layer.x, layer.y, popup_width, popup_height);
            layer.z = i32::MAX - 1;
            layer.visible = false;
            layer.shadow = true;
            layer.set_blur_radius(tokens::BLUR_RADIUS);
        }
        Some(Self { surface, popup, width, height, last_layout: None,
            last_occupied: [false; WORKSPACES], clock: *b"--:--", panel_open: false,
            profile: "max", volume: None, notifications: true,
            notification: None, power_armed: None, popup_radius: tokens::POPUP_RADIUS })
    }

    pub fn surface(&self) -> u32 { self.surface }

    pub fn panel_open(&self) -> bool { self.panel_open }

    pub fn set_clock(&mut self, clock: [u8; 5]) {
        if self.clock != clock { self.clock = clock; self.last_layout = None; }
    }

    pub fn set_quick_state(&mut self, profile: &'static str, volume: Option<u8>, notifications: bool) {
        if self.profile != profile || self.volume != volume || self.notifications != notifications {
            self.profile = profile; self.volume = volume; self.notifications = notifications;
            self.last_layout = None;
        }
    }

    pub fn set_notification(&mut self, notification: Option<&'static str>) {
        if self.notification != notification { self.notification = notification; self.last_layout = None; }
    }

    pub fn set_power_armed(&mut self, action: Option<PanelAction>) {
        if self.power_armed != action { self.power_armed = action; self.last_layout = None; }
    }

    pub fn set_popup_radius(&mut self, radius: i32) {
        let radius = radius.clamp(0, tokens::POPUP_RADIUS);
        if self.popup_radius != radius { self.popup_radius = radius; self.last_layout = None; }
    }

    pub fn action_at(&self, x: i32, y: i32) -> Option<PanelAction> {
        if y >= 0 && y < 32 && x >= self.width - 144 { return Some(PanelAction::Toggle); }
        if !self.panel_open { return None; }
        let left = (self.width - 296).max(0);
        if x < left || x >= self.width - 8 || y < 36 || y >= 348 { return Some(PanelAction::Dismiss); }
        Some(match y {
            68..=105 => PanelAction::Profile,
            112..=149 if x < left + 144 => PanelAction::VolumeDown,
            112..=149 => PanelAction::VolumeUp,
            156..=193 => PanelAction::Notifications,
            204..=241 if x < left + 144 => PanelAction::Shutdown,
            204..=241 => PanelAction::Reboot,
            252..=289 => PanelAction::Logout,
            _ => PanelAction::Dismiss,
        })
    }

    pub fn toggle_panel(&mut self) { self.panel_open = !self.panel_open; self.last_layout = None; }
    pub fn close_panel(&mut self) { if self.panel_open { self.panel_open = false; self.last_layout = None; } }

    pub fn paint(&mut self, wm: &WindowManager, compositor: &mut Compositor) -> bool {
        if wm.output().width != self.width || wm.output().height != self.height
            || compositor.width() != self.width || compositor.height() != self.height {
            return false;
        }
        let Ok(layout) = wm.layout() else { return false; };
        let occupied = core::array::from_fn(|index| {
            let workspace = wm.workspace(index as u8 + 1).expect("workspace number");
            workspace.tree.root.is_some() || !workspace.floats.is_empty()
        });
        if self.last_layout.as_ref() == Some(&layout) && self.last_occupied == occupied {
            return true;
        }
        let Some(surface) = compositor.surface_mut(self.surface) else { return false; };
        surface.pixels.fill(0);
        surface.fill_rect(layout.bar, tokens::TOPBAR);
        surface.fill_rect(Rect::new(0, layout.bar.bottom() - 1, self.width, 1), tokens::RULE);
        for number in 1..=WORKSPACES {
            let x = 8 + (number as i32 - 1) * 28;
            if x + 28 > self.width { break; }
            let occupied = occupied[number - 1];
            let ink = if number as u8 == layout.workspace { tokens::PRIMARY }
                else if occupied { tokens::SECONDARY } else { tokens::DISABLED };
            if number as u8 == layout.workspace {
                surface.fill_round_rect(Rect::new(x + 2, 3, 24, 23), 6, tokens::SELECTION);
            }
            draw_digit(surface, number - 1, x + 11, 8, ink);
            if occupied {
                surface.fill_rect(Rect::new(x + 12, 25, 3, 3), ink);
            }
            if number as u8 == layout.workspace {
                surface.fill_rect(Rect::new(x, 30, 28, 2), tokens::FOCUS);
            }
        }
        draw_text(surface, self.width / 2 - 20, 8, core::str::from_utf8(&self.clock).unwrap_or("--:--"), tokens::PRIMARY);
        surface.fill_round_rect(Rect::new(self.width - 140, 3, 132, 25), 7, tokens::SELECTION);
        draw_text(surface, self.width - 128, 8, "Settings  v", tokens::PRIMARY);
        paint_boundaries(surface, &layout);
        surface.invalidate_all();
        let Some(popup) = compositor.surface_mut(self.popup) else { return false; };
        popup.visible = self.panel_open;
        if self.panel_open {
            popup.pixels.fill(0);
            self.paint_panel(popup);
            popup.invalidate_all();
        }
        self.last_layout = Some(layout);
        self.last_occupied = occupied;
        true
    }

    fn paint_panel(&self, surface: &mut crate::gfx::Surface) {
        let x = 0;
        let w = surface.width;
        surface.fill_round_rect(Rect::new(x, 0, w, surface.height), self.popup_radius, tokens::INACTIVE_BORDER);
        surface.clear_rect(Rect::new(x + 1, 1, w - 2, surface.height - 2));
        surface.fill_round_rect(Rect::new(x + 1, 1, w - 2, surface.height - 2),
            (self.popup_radius - 1).max(0), tokens::GLASS_TINT);
        draw_text(surface, x + 12, 8, "Quick settings", tokens::PRIMARY);
        panel_row(surface, x, 32, w, "Performance", self.profile);
        panel_row(surface, x, 76, w, "Volume -", if self.volume.is_some() { "Volume +" } else { "Unavailable" });
        if let Some(volume) = self.volume {
            let fill = (w - 24) * volume as i32 / 100;
            surface.fill_rect(Rect::new(x + 12, 109, fill, 2), tokens::PRIMARY);
        }
        panel_row(surface, x, 120, w, "Notifications", if self.notifications { "On" } else { "Off" });
        panel_row(surface, x, 168, w,
            if self.power_armed == Some(PanelAction::Shutdown) { "Confirm off" } else { "Power off" },
            if self.power_armed == Some(PanelAction::Reboot) { "Confirm restart" } else { "Reboot" });
        panel_row(surface, x, 216, w, "Log out", "");
        if let Some(message) = self.notification {
            draw_text(surface, x + 12, 266, message, tokens::SECONDARY);
        }
    }

    pub fn remove(self, compositor: &mut Compositor) {
        compositor.remove_surface(self.popup);
        compositor.remove_surface(self.surface);
    }
}

fn panel_row(surface: &mut crate::gfx::Surface, x: i32, y: i32, w: i32, left: &str, right: &str) {
    surface.fill_round_rect(Rect::new(x + 8, y, w - 16, 38), 6, tokens::SELECTION);
    draw_text(surface, x + 16, y + 10, left, tokens::PRIMARY);
    if !right.is_empty() { draw_text(surface, x + w - 16 - right.len() as i32 * 8, y + 10, right, tokens::SECONDARY); }
}

fn draw_text(surface: &mut crate::gfx::Surface, x: i32, y: i32, text: &str, color: u32) {
    for (index, byte) in text.bytes().enumerate() {
        let glyph = font::glyph(byte);
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..8 {
                if bits & (0x80 >> column) != 0 {
                    surface.put(x + index as i32 * 8 + column, y + row as i32, color);
                }
            }
        }
    }
}

fn draw_digit(surface: &mut crate::gfx::Surface, digit: usize, x: i32, y: i32, ink: u32) {
    for row in 0..5 {
        let bits = DIGITS[digit * 5 + row];
        for column in 0..3 {
            if bits & (1 << (2 - column)) != 0 {
                surface.fill_rect(Rect::new(x + column * 2, y + row as i32 * 2, 2, 2), ink);
            }
        }
    }
}

fn paint_boundaries(surface: &mut crate::gfx::Surface, layout: &OutputLayout) {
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
