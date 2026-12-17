use alloc::vec::Vec;

use super::{OutputLayout, WindowManager, WORKSPACES};
use crate::gfx::{tokens, Compositor, Rect, OPAQUE};

const BAR_Z: i32 = i32::MAX - 1;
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
    width: i32,
    height: i32,
    last_layouts: Vec<OutputLayout>,
    last_occupied: Vec<[bool; WORKSPACES]>,
}

impl OutputUi {
    pub fn new(compositor: &mut Compositor) -> Option<Self> {
        let width = compositor.width();
        let height = compositor.height();
        let surface = compositor.add_surface(width, height)?;
        let layer = compositor.surface_mut(surface)?;
        layer.z = BAR_Z;
        layer.opacity = OPAQUE;
        Some(Self { surface, width, height,
            last_layouts: Vec::new(), last_occupied: Vec::new() })
    }

    pub fn surface(&self) -> u32 { self.surface }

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
        if self.last_layouts == layouts && self.last_occupied == occupied {
            return true;
        }
        let Some(surface) = compositor.surface_mut(self.surface) else { return false; };
        surface.pixels.fill(0);
        for (layout_index, layout) in layouts.iter().enumerate() {
            let bar = layout.bar;
            surface.fill_rect(bar, tokens::TOPBAR);
            surface.fill_rect(Rect::new(bar.x, bar.bottom() - 1, bar.width, 1), tokens::RULE);
            let flags = &occupied[layout_index];
            for number in 1..=WORKSPACES {
                let x = bar.x + 8 + (number as i32 - 1) * 28;
                if x + 28 > bar.right() { break; }
                let occupied = flags[number - 1];
                let ink = if number as u8 == layout.workspace { tokens::PRIMARY }
                    else if occupied { tokens::SECONDARY } else { tokens::DISABLED };
                draw_digit(surface, number - 1, x + 11, bar.y + 8, ink);
                if occupied {
                    surface.fill_rect(Rect::new(x + 12, bar.y + 25, 3, 3), ink);
                }
                if number as u8 == layout.workspace {
                    surface.fill_rect(Rect::new(x, bar.y + 30, 28, 2), tokens::FOCUS);
                }
            }
            paint_boundaries(surface, layout);
        }
        surface.invalidate_all();
        self.last_layouts = layouts;
        self.last_occupied = occupied;
        true
    }

    pub fn remove(self, compositor: &mut Compositor) {
        compositor.remove_surface(self.surface);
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
