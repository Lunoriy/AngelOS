//! ANGEL GFX window layer — focus order, window chrome and the close box.
//!
//! A window is one compositor surface with a border, a body and a title bar.
//! The window that was used last sits on top and receives the keyboard. Alt+Tab
//! moves to the next window in the open order and Shift+Alt+Tab moves back, both
//! wrapping at the ends. A mouse click focuses the topmost window under the
//! pointer, and a click in the close box closes only that window; the program
//! that opened it is not closed here.
//!
//! The focused window uses a white edge; the others use grey. The focused title
//! bar stays dark enough for white text. Titles use the existing 13x15 font and the
//! close box is a few lines drawn from code. Every change goes through
//! `Surface::invalidate` and the compositor's damage pass, so overlapping
//! windows are repainted once and no stale pixels stay behind.
//!
//! This module has no kernel dependency and is compiled and tested on the host
//! by `tests/windows.rs`.

use alloc::string::String;
use alloc::vec::Vec;

use super::{
    font, OPAQUE, Compositor, Rect, Surface,
};

/// Accent colour of the focused title bar, as an RGB value (`0x00RRGGBB`).
pub const ACCENT: u32 = 0x00FF_FFFF;
/// Opaque form of [`ACCENT`], used to paint the active title bar.
pub const TITLE_BAR_ACTIVE: u32 = 0xFF30_3030;
/// Grey title bar of an unfocused window.
pub const TITLE_BAR_INACTIVE: u32 = 0xFF20_2020;
/// Border colour around a window.
pub const WINDOW_FRAME_COLOR: u32 = 0xFF40_4040;
/// Body colour of a window.
pub const WINDOW_BODY_COLOR: u32 = 0xE010_1010;
/// Title text colour.
pub const WINDOW_TEXT_COLOR: u32 = 0xFFFF_FFFF;
/// Colour of the close box lines.
pub const CLOSE_LINE_COLOR: u32 = 0xFFFF_FFFF;

/// Height of the title bar, in pixels.
pub const TITLE_HEIGHT: i32 = super::tokens::FLOAT_TITLE_HEIGHT;
/// Width of the window border, in pixels.
pub const BORDER: i32 = super::tokens::FOCUS_WIDTH;
/// Size of the square close box, in pixels.
pub const CLOSE_SIZE: i32 = 16;
/// Gap between the close box and the inner right edge of the window.
pub const CLOSE_MARGIN: i32 = 4;
/// Smallest window this layer accepts.
pub const MIN_WIDTH: i32 = BORDER * 2 + CLOSE_SIZE + CLOSE_MARGIN * 2 + 8;
pub const MIN_HEIGHT: i32 = BORDER * 2 + TITLE_HEIGHT + 4;
/// Base z-order of the first window; the cursor keeps `i32::MAX`.
pub const WINDOW_Z_BASE: i32 = 100;

/// One open window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// Stable window id from the manager, never reused.
    pub id: u32,
    /// Title text drawn in the title bar.
    pub title: String,
    /// Screen-space rectangle of the window.
    pub rect: Rect,
    /// Id of the compositor surface that holds the window pixels.
    pub surface: u32,
    /// Current z-order in the compositor.
    pub z: i32,
    /// True when this window is the focused one.
    pub active: bool,
}

impl Window {
    /// Screen-space close box rectangle of this window.
    pub fn close_box(&self) -> Rect {
        close_box_rect(self.rect)
    }

    /// A screen point inside the title bar that is clear of the title text and
    /// the close box, used to read the title bar colour back from the frame.
    pub fn title_probe(&self) -> (i32, i32) {
        title_probe(self.rect)
    }
}

/// Result of one mouse click in screen coordinates.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClickResult {
    /// No window was under the pointer.
    Ignored,
    /// The window with this id now has focus.
    Focused(u32),
    /// The window with this id was closed by its close box.
    Closed(u32),
}

/// Focus order across open windows and the window chrome on the compositor.
pub struct WindowManager {
    windows: Vec<Window>,
    /// Open order, which is also the alt-tab cycle.
    order: Vec<u32>,
    active: Option<u32>,
    next_id: u32,
}

impl Default for WindowManager {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowManager {
    pub fn new() -> WindowManager {
        WindowManager {
            windows: Vec::new(),
            order: Vec::new(),
            active: None,
            next_id: 1,
        }
    }

    pub fn len(&self) -> usize {
        self.windows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    pub fn windows(&self) -> &[Window] {
        &self.windows
    }

    pub fn window(&self, id: u32) -> Option<&Window> {
        self.windows.iter().find(|window| window.id == id)
    }

    pub fn active(&self) -> Option<u32> {
        self.active
    }

    /// Ids in the focus cycle, in open order.
    pub fn order(&self) -> &[u32] {
        &self.order
    }

    /// Open a window, put it on top and give it focus.
    ///
    /// Returns `None` when the rectangle is too small or the compositor refuses
    /// the surface; in that case nothing is added.
    pub fn open(
        &mut self,
        compositor: &mut Compositor,
        title: &str,
        rect: Rect,
    ) -> Option<u32> {
        if rect.is_empty() || rect.width < MIN_WIDTH || rect.height < MIN_HEIGHT {
            return None;
        }
        let surface_id = compositor.add_surface(rect.width, rect.height)?;
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        if let Some(surface) = compositor.surface_mut(surface_id) {
            surface.x = rect.x;
            surface.y = rect.y;
            surface.z = WINDOW_Z_BASE;
            surface.opacity = OPAQUE;
            surface.set_glass_material();
            paint_frame(surface, title, false);
        }
        self.windows.push(Window {
            id,
            title: String::from(title),
            rect,
            surface: surface_id,
            z: WINDOW_Z_BASE,
            active: false,
        });
        self.order.push(id);
        self.active = Some(id);
        self.apply_focus(compositor);
        Some(id)
    }

    /// Close one window. Returns false when the id is unknown.
    ///
    /// Only this window and its surface are removed. Nothing here closes a
    /// program or touches the other windows beyond restoring their stack order.
    pub fn close(&mut self, compositor: &mut Compositor, id: u32) -> bool {
        let Some(index) = self.windows.iter().position(|window| window.id == id) else {
            return false;
        };
        let order_pos = self
            .order
            .iter()
            .position(|&entry| entry == id)
            .unwrap_or(0);
        let was_active = self.active == Some(id);
        let window = self.windows.remove(index);
        compositor.remove_surface(window.surface);
        self.order.retain(|&entry| entry != id);
        if was_active {
            self.active = if self.order.is_empty() {
                None
            } else {
                Some(self.order[order_pos % self.order.len()])
            };
        }
        self.apply_focus(compositor);
        true
    }

    /// Give focus to a window and raise it above the others.
    pub fn focus(&mut self, compositor: &mut Compositor, id: u32) -> bool {
        if self.active == Some(id) || !self.windows.iter().any(|window| window.id == id) {
            return false;
        }
        self.active = Some(id);
        self.apply_focus(compositor);
        true
    }

    /// Alt+Tab (`backwards == false`) to the next window in the open order, or
    /// Shift+Alt+Tab (`backwards == true`) to the previous one. Both wrap.
    ///
    /// With no window open this does nothing and returns `None`.
    pub fn focus_next(&mut self, compositor: &mut Compositor, backwards: bool) -> Option<u32> {
        if self.order.is_empty() {
            return None;
        }
        let current = self
            .active
            .and_then(|id| self.order.iter().position(|&entry| entry == id))
            .unwrap_or(0);
        let count = self.order.len();
        let next = if backwards {
            (current + count - 1) % count
        } else {
            (current + 1) % count
        };
        let id = self.order[next];
        if self.active == Some(id) {
            self.apply_focus(compositor);
        } else {
            self.active = Some(id);
            self.apply_focus(compositor);
        }
        Some(id)
    }

    /// One left-button click at screen coordinates `(x, y)`.
    ///
    /// The topmost window under the point is the only candidate. A click in its
    /// close box closes it; any other click focuses it.
    pub fn click(&mut self, compositor: &mut Compositor, x: i32, y: i32) -> ClickResult {
        let Some(top) = self.topmost_at(x, y) else {
            return ClickResult::Ignored;
        };
        let Some(window) = self.window(top).cloned() else {
            return ClickResult::Ignored;
        };
        if window.close_box().contains(x, y) {
            if self.close(compositor, top) {
                return ClickResult::Closed(top);
            }
            return ClickResult::Ignored;
        }
        if self.active != Some(top) {
            self.focus(compositor, top);
        }
        ClickResult::Focused(top)
    }

    fn topmost_at(&self, x: i32, y: i32) -> Option<u32> {
        let mut best: Option<&Window> = None;
        for window in self.windows.iter() {
            if !window.rect.contains(x, y) {
                continue;
            }
            match best {
                Some(current) if current.z >= window.z => {}
                _ => best = Some(window),
            }
        }
        best.map(|window| window.id)
    }

    /// Rewrite the stack order and the two title bars a focus change can alter.
    fn apply_focus(&mut self, compositor: &mut Compositor) {
        let active = self.active;
        let mut repaint: Vec<(u32, String, bool)> = Vec::new();
        for window in self.windows.iter_mut() {
            let want = Some(window.id) == active;
            if window.active != want {
                window.active = want;
                repaint.push((window.surface, window.title.clone(), want));
            }
        }

        // Non-active windows keep their open order, the active one is last and
        // therefore on top. A changed z damages the whole surface so every
        // overlap with a neighbour is recomposed.
        let mut desired: Vec<(u32, i32)> = Vec::new();
        let mut rank = 0i32;
        for &id in self.order.iter() {
            if Some(id) != active {
                desired.push((id, WINDOW_Z_BASE + rank));
                rank += 1;
            }
        }
        if let Some(id) = active {
            if self.order.contains(&id) {
                desired.push((id, WINDOW_Z_BASE + rank));
            }
        }
        for (id, z) in desired {
            if let Some(window) = self.windows.iter_mut().find(|window| window.id == id) {
                if window.z != z {
                    window.z = z;
                    if let Some(surface) = compositor.surface_mut(window.surface) {
                        surface.z = z;
                        surface.invalidate_all();
                    }
                }
            }
        }

        for (surface_id, title, focused) in repaint {
            if let Some(surface) = compositor.surface_mut(surface_id) {
                paint_frame(surface, &title, focused);
            }
        }
    }
}

/// Screen-space close box of a window with rectangle `rect`.
pub fn close_box_rect(rect: Rect) -> Rect {
    let x = rect.x + rect.width - BORDER - CLOSE_MARGIN - CLOSE_SIZE;
    let y = rect.y + BORDER + (TITLE_HEIGHT - CLOSE_SIZE) / 2;
    Rect::new(x, y, CLOSE_SIZE, CLOSE_SIZE)
}

/// Screen point inside the title bar, clear of the title text and close box.
/// It sits just left of the close box, in the strip title clipping keeps free,
/// which stays visible under the usual cascaded layout.
pub fn title_probe(rect: Rect) -> (i32, i32) {
    (
        rect.x + rect.width - BORDER - CLOSE_MARGIN - CLOSE_SIZE - 4,
        rect.y + BORDER + TITLE_HEIGHT / 2,
    )
}

/// Paint the border, body and title bar of a fresh window.
fn paint_frame(surface: &mut Surface, title: &str, active: bool) {
    let full = Rect::new(0, 0, surface.width, surface.height);
    surface.pixels.fill(0);
    let edge = if active { super::tokens::FOCUS } else { WINDOW_FRAME_COLOR };
    surface.fill_round_rect(full, super::tokens::FLOAT_RADIUS, edge);
    let inner = Rect::new(
        BORDER,
        BORDER,
        surface.width - 2 * BORDER,
        surface.height - 2 * BORDER,
    );
    surface.clear_rect(inner);
    surface.fill_round_rect(inner, super::tokens::FLOAT_RADIUS - BORDER, WINDOW_BODY_COLOR);
    paint_title_bar(surface, title, active);
}

/// Paint the title bar, the title and the close box. The whole title bar is
/// filled first, so switching focus replaces every old text pixel.
fn paint_title_bar(surface: &mut Surface, title: &str, active: bool) {
    let bar = Rect::new(
        BORDER,
        BORDER,
        surface.width - 2 * BORDER,
        TITLE_HEIGHT,
    );
    let colour = if active {
        TITLE_BAR_ACTIVE
    } else {
        TITLE_BAR_INACTIVE
    };
    surface.fill_rect(bar, colour);
    draw_title(surface, title);
    draw_close_box(surface);
}

/// Draw the title with the anti-aliased UI font. A long title is clipped
/// before the close box instead of painting over it.
fn draw_title(surface: &mut Surface, title: &str) {
    let ui = font::ui();
    let y = BORDER + (TITLE_HEIGHT - font::UI_LINE) / 2 + 2;
    let limit = surface.width - BORDER - CLOSE_MARGIN - CLOSE_SIZE - 6;
    let clip = Rect::new(BORDER + 4, BORDER, (limit - BORDER - 4).max(0), TITLE_HEIGHT);
    font::draw_clipped(surface, ui, BORDER + 8, y, title, WINDOW_TEXT_COLOR, clip);
}

/// Draw the close box as an outline and an X, a few lines from code.
fn draw_close_box(surface: &mut Surface) {
    let box_rect = close_box_rect(Rect::new(0, 0, surface.width, surface.height));
    let x0 = box_rect.x;
    let y0 = box_rect.y;
    surface.fill_rect(Rect::new(x0, y0, CLOSE_SIZE, 1), CLOSE_LINE_COLOR);
    surface.fill_rect(
        Rect::new(x0, y0 + CLOSE_SIZE - 1, CLOSE_SIZE, 1),
        CLOSE_LINE_COLOR,
    );
    surface.fill_rect(Rect::new(x0, y0, 1, CLOSE_SIZE), CLOSE_LINE_COLOR);
    surface.fill_rect(
        Rect::new(x0 + CLOSE_SIZE - 1, y0, 1, CLOSE_SIZE),
        CLOSE_LINE_COLOR,
    );
    let inset = 3;
    let span = CLOSE_SIZE - 2 * inset;
    for step in 0..span {
        let left = x0 + inset + step;
        let right = x0 + CLOSE_SIZE - 1 - inset - step;
        let y = y0 + inset + step;
        surface.put(left, y, CLOSE_LINE_COLOR);
        surface.put(right, y, CLOSE_LINE_COLOR);
    }
}
