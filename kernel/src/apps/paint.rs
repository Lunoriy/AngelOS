//! Drawing in shades of grey, saved as a BMP file.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use super::{volume, Key, Reply, WindowApp};
use crate::gfx::icons::{self, Icon};
use crate::gfx::widgets::{self, Look};
use crate::gfx::{font, tokens, Rect, Surface};

const WIDTH: i32 = 960;
const HEIGHT: i32 = 600;
const BAR: i32 = 92;
const MAX_UNDO: usize = 8;
const SHADES: [u8; 8] = [0, 40, 80, 120, 160, 200, 228, 255];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool { Brush, Eraser, Line, Frame, Ellipse, Fill }

const TOOLS: [(Tool, &str); 6] = [(Tool::Brush, "Brush"), (Tool::Eraser, "Eraser"), (Tool::Line, "Line"),
    (Tool::Frame, "Box"), (Tool::Ellipse, "Circle"), (Tool::Fill, "Fill")];

pub struct Paint {
    pixels: Vec<u8>,
    undo: Vec<Vec<u8>>,
    /// The picture before the shape that is being dragged.
    base: Option<Vec<u8>>,
    tool: Tool,
    shade: u8,
    width: i32,
    start: (i32, i32),
    last: (i32, i32),
    drawing: bool,
    sizing: bool,
    status: String,
    size: (i32, i32),
}

/// Integer square root.
fn root(value: i64) -> i64 {
    let mut guess = value.max(1);
    loop {
        let next = (guess + value / guess) / 2;
        if next >= guess { return guess; }
        guess = next;
    }
}

impl Paint {
    pub fn new() -> Self {
        Self { pixels: vec![255; (WIDTH * HEIGHT) as usize], undo: Vec::new(), base: None, tool: Tool::Brush, shade: 0,
            width: 6, start: (0, 0), last: (0, 0), drawing: false, sizing: false, status: String::new(), size: (0, 0) }
    }

    /// Where the picture is on the window, and its size there.
    fn canvas(&self) -> Rect {
        let room = Rect::new(12, BAR, self.size.0 - 24, self.size.1 - BAR - 12);
        let (mut width, mut height) = (room.width, room.width * HEIGHT / WIDTH);
        if height > room.height { height = room.height; width = height * WIDTH / HEIGHT; }
        Rect::new(room.x + (room.width - width) / 2, room.y + (room.height - height) / 2, width.max(1), height.max(1))
    }

    fn at(&self, x: i32, y: i32) -> (i32, i32) {
        let canvas = self.canvas();
        ((x - canvas.x) * WIDTH / canvas.width, (y - canvas.y) * HEIGHT / canvas.height)
    }

    fn ink(&self) -> u8 { if self.tool == Tool::Eraser { 255 } else { self.shade } }

    /// A stroke with round ends and soft edges between two points.
    fn stroke(&mut self, from: (i32, i32), to: (i32, i32)) {
        let ink = self.ink() as i64;
        // Everything in 1/16 pixel.
        let radius = self.width as i64 * 8;
        let pad = self.width / 2 + 2;
        let (left, right) = ((from.0.min(to.0) - pad).max(0), (from.0.max(to.0) + pad).min(WIDTH - 1));
        let (top, bottom) = ((from.1.min(to.1) - pad).max(0), (from.1.max(to.1) + pad).min(HEIGHT - 1));
        let (dx, dy) = ((to.0 - from.0) as i64 * 16, (to.1 - from.1) as i64 * 16);
        let length = (dx * dx + dy * dy).max(1);
        for y in top..=bottom {
            for x in left..=right {
                let (px, py) = ((x - from.0) as i64 * 16, (y - from.1) as i64 * 16);
                let along = (px * dx + py * dy).clamp(0, length);
                let (ox, oy) = (px - dx * along / length, py - dy * along / length);
                let distance = root(ox * ox + oy * oy);
                let cover = (radius + 8 - distance).clamp(0, 16);
                if cover == 0 { continue; }
                let pixel = &mut self.pixels[(y * WIDTH + x) as usize];
                let mixed = (*pixel as i64 * (16 - cover) + ink * cover) / 16;
                *pixel = mixed as u8;
            }
        }
    }

    fn shape(&mut self, to: (i32, i32)) {
        let (from, tool) = (self.start, self.tool);
        match tool {
            Tool::Line => self.stroke(from, to),
            Tool::Frame => {
                for (a, b) in [(from, (to.0, from.1)), ((to.0, from.1), to), (to, (from.0, to.1)), ((from.0, to.1), from)] {
                    self.stroke(a, b);
                }
            }
            Tool::Ellipse => {
                let (cx, cy) = ((from.0 + to.0) / 2, (from.1 + to.1) / 2);
                let (rx, ry) = (((to.0 - from.0) / 2).abs().max(1) as i64, ((to.1 - from.1) / 2).abs().max(1) as i64);
                // 64 points; each quarter follows x = 1 - t^2, y = 2t on 1 + t^2.
                let mut points = Vec::new();
                for quarter in 0..4 {
                    for step in 0..16i64 {
                        let divisor = 256 + step * step;
                        let (c, s) = ((256 - step * step) * 1024 / divisor, 32 * step * 1024 / divisor);
                        let (x, y) = [(c, s), (-s, c), (-c, -s), (s, -c)][quarter];
                        points.push((cx + (x * rx / 1024) as i32, cy + (y * ry / 1024) as i32));
                    }
                }
                for index in 0..points.len() { self.stroke(points[index], points[(index + 1) % points.len()]); }
            }
            _ => {}
        }
    }

    fn fill(&mut self, x: i32, y: i32) {
        let old = self.pixels[(y * WIDTH + x) as usize];
        if old == self.shade { return; }
        // Close shades count as the same area, so soft edges fill too.
        let same = |pixel: u8| pixel.abs_diff(old) <= 24;
        let mut seen = vec![false; self.pixels.len()];
        let mut queue = vec![(x, y)];
        while let Some((x, y)) = queue.pop() {
            let row = y * WIDTH;
            let open = |x: i32, y: i32, seen: &[bool], pixels: &[u8]| {
                let index = (y * WIDTH + x) as usize;
                !seen[index] && same(pixels[index])
            };
            if !open(x, y, &seen, &self.pixels) { continue; }
            let (mut left, mut right) = (x, x);
            while left > 0 && open(left - 1, y, &seen, &self.pixels) { left -= 1; }
            while right < WIDTH - 1 && open(right + 1, y, &seen, &self.pixels) { right += 1; }
            for x in left..=right { seen[(row + x) as usize] = true; }
            for next in [y - 1, y + 1] {
                if next < 0 || next >= HEIGHT { continue; }
                let mut inside = false;
                for x in left..=right {
                    let free = open(x, next, &seen, &self.pixels);
                    if free && !inside { queue.push((x, next)); }
                    inside = free;
                }
            }
        }
        for (pixel, seen) in self.pixels.iter_mut().zip(seen) { if seen { *pixel = self.shade; } }
    }

    fn remember(&mut self) {
        if self.undo.len() == MAX_UNDO { self.undo.remove(0); }
        self.undo.push(self.pixels.clone());
    }

    fn step_back(&mut self) -> Reply {
        let Some(pixels) = self.undo.pop() else { return Reply::Idle; };
        self.pixels = pixels;
        Reply::Redraw
    }

    fn clear(&mut self) -> Reply { self.remember(); self.pixels.fill(255); Reply::Redraw }

    /// Save as an 8-bit grey BMP under the first free name.
    fn save(&mut self) -> Reply {
        let home = volume::home();
        let used: Vec<String> = volume::list(&home).unwrap_or_default().into_iter().map(|entry| entry.name).collect();
        let name = (1..).map(|number| format!("drawing-{}.bmp", number)).find(|name| !used.contains(name)).unwrap_or_default();
        let offset = 54 + 1024u32;
        let mut file = Vec::with_capacity(offset as usize + self.pixels.len());
        file.extend(b"BM");
        file.extend((offset + self.pixels.len() as u32).to_le_bytes());
        file.extend([0; 4]);
        file.extend(offset.to_le_bytes());
        file.extend(40u32.to_le_bytes());
        file.extend(WIDTH.to_le_bytes());
        file.extend(HEIGHT.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(8u16.to_le_bytes());
        file.extend([0; 4]);
        file.extend((self.pixels.len() as u32).to_le_bytes());
        file.extend([0; 16]);
        for shade in 0..=255u8 { file.extend([shade, shade, shade, 0]); }
        // The width is a multiple of four, so the rows need no padding.
        for row in self.pixels.chunks(WIDTH as usize).rev() { file.extend(row); }
        self.status = match volume::save(&files_view::join(&home, &name), &file) {
            Ok(()) => format!("Saved as {}", name),
            Err(error) => format!("Not saved: {}", error),
        };
        Reply::Redraw
    }

    fn tool_rect(index: usize) -> Rect { Rect::new(12 + index as i32 * 74, 8, 70, 32) }
    fn shade_rect(index: usize) -> Rect { Rect::new(12 + index as i32 * 34, 50, 28, 28) }
    fn slider() -> Rect { Rect::new(340, 50, 160, 28) }
    fn action_rect(&self, index: i32) -> Rect { Rect::new(self.size.0 - 12 - (3 - index) * 42 + 4, 8, 38, 32) }
}

const _: () = assert!(WIDTH % 4 == 0);

impl WindowApp for Paint {
    fn title(&self) -> String { String::from("Paint") }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        for (index, (tool, name)) in TOOLS.iter().enumerate() {
            widgets::button(surface, Self::tool_rect(index), name, if *tool == self.tool { Look::Active } else { Look::Normal });
        }
        for (index, icon) in [Icon::ChevronLeft, Icon::Trash, Icon::Save].into_iter().enumerate() {
            widgets::icon_button(surface, self.action_rect(index as i32), icon, "", Look::Normal);
        }
        for (index, shade) in SHADES.iter().enumerate() {
            let rect = Self::shade_rect(index);
            let value = *shade as u32;
            surface.fill_round_rect(rect, 14, 0xFF00_0000 | value << 16 | value << 8 | value);
            widgets::outline(surface, rect, 14, tokens::TRACK_HIGH);
            if *shade == self.shade {
                widgets::outline(surface, Rect::new(rect.x - 3, rect.y - 3, 34, 34), 17, tokens::FOCUS);
            }
        }
        icons::draw(surface, Icon::Pencil, 310, 56, 16, tokens::SECONDARY);
        widgets::slider(surface, Self::slider(), (self.width - 1) * 100 / 47, true);
        font::draw(surface, font::small(), 512, 55, &format!("{} px", self.width), tokens::SECONDARY);
        font::draw_right(surface, font::small(), surface.width - 16, 55, &self.status, tokens::SECONDARY);
        let canvas = self.canvas();
        for y in 0..canvas.height {
            let source = (y * HEIGHT / canvas.height * WIDTH) as usize;
            let row = ((canvas.y + y) * surface.width + canvas.x) as usize;
            for x in 0..canvas.width {
                let shade = self.pixels[source + (x * WIDTH / canvas.width) as usize] as u32;
                surface.pixels[row + x as usize] = 0xFF00_0000 | shade << 16 | shade << 8 | shade;
            }
        }
        widgets::outline(surface, Rect::new(canvas.x - 1, canvas.y - 1, canvas.width + 2, canvas.height + 2), 0, tokens::TRACK_HIGH);
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Ctrl(b'z') | Key::Backspace => return self.step_back(),
            Key::Ctrl(b's') => return self.save(),
            Key::Delete => return self.clear(),
            Key::Char(b'+' | b'=' | b']') => self.width = (self.width + 1).min(48),
            Key::Char(b'-' | b'[') => self.width = (self.width - 1).max(1),
            Key::Char(byte @ b'1'..=b'8') => self.shade = SHADES[(byte - b'1') as usize],
            Key::Char(byte) => match b"belrcf".iter().position(|key| *key == byte) {
                Some(index) => self.tool = TOOLS[index].0,
                None => return Reply::Idle,
            },
            _ => return Reply::Idle,
        }
        Reply::Redraw
    }

    fn press(&mut self, x: i32, y: i32, _double: bool) -> Reply {
        self.status.clear();
        if let Some(index) = (0..TOOLS.len()).find(|index| Self::tool_rect(*index).contains(x, y)) {
            self.tool = TOOLS[index].0;
            return Reply::Redraw;
        }
        if let Some(index) = (0..SHADES.len()).find(|index| Self::shade_rect(*index).contains(x, y)) {
            self.shade = SHADES[index];
            if self.tool == Tool::Eraser { self.tool = Tool::Brush; }
            return Reply::Redraw;
        }
        if Self::slider().contains(x, y) { self.sizing = true; return self.drag(x, y); }
        for index in 0..3 {
            if self.action_rect(index).contains(x, y) {
                return match index { 0 => self.step_back(), 1 => self.clear(), _ => self.save() };
            }
        }
        if !self.canvas().contains(x, y) { return Reply::Idle; }
        let at = self.at(x, y);
        self.remember();
        self.start = at;
        self.last = at;
        match self.tool {
            Tool::Fill => self.fill(at.0.clamp(0, WIDTH - 1), at.1.clamp(0, HEIGHT - 1)),
            Tool::Brush | Tool::Eraser => { self.drawing = true; self.stroke(at, at); }
            _ => { self.drawing = true; self.base = Some(self.pixels.clone()); }
        }
        Reply::Redraw
    }

    fn drag(&mut self, x: i32, y: i32) -> Reply {
        if self.sizing {
            let width = 1 + widgets::slider_value(Self::slider(), x) * 47 / 100;
            return Reply::redraw(core::mem::replace(&mut self.width, width) != width);
        }
        if !self.drawing { return Reply::Idle; }
        let at = self.at(x, y);
        if at == self.last { return Reply::Idle; }
        match &self.base {
            Some(base) => { self.pixels.copy_from_slice(base); self.shape(at); }
            None => self.stroke(self.last, at),
        }
        self.last = at;
        Reply::Redraw
    }

    fn release(&mut self) -> Reply {
        self.sizing = false;
        self.drawing = false;
        self.base = None;
        Reply::Idle
    }
}
