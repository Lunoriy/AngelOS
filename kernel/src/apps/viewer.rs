//! Picture viewer: fit or zoom, pan, and step through the folder.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::{files, volume, Key, Reply, WindowApp};
use crate::browser::image::{self, Image};
use crate::gfx::icons::Icon;
use crate::gfx::widgets::{self, Look};
use crate::gfx::wm::AppKind;
use crate::gfx::{font, tokens, Rect, Surface};

const BAR: i32 = 48;
/// Zoom steps in percent.
const STEPS: [i32; 12] = [10, 25, 33, 50, 67, 100, 150, 200, 300, 400, 600, 800];

#[derive(Clone, Copy)]
enum Tool { Previous, Next, Smaller, Larger, Fit }

pub struct Viewer {
    path: Option<String>,
    image: Option<Image>,
    note: String,
    /// `None` fits the window.
    zoom: Option<i32>,
    /// Image centre relative to the middle of the view, in screen pixels.
    pan: (i32, i32),
    grab: Option<(i32, i32)>,
    size: (i32, i32),
}

/// Average colour of a block of the picture, over a checkerboard where the
/// picture is transparent.
fn sample(image: &Image, x0: u32, y0: u32, x1: u32, y1: u32, check: u32) -> u32 {
    let (mut red, mut green, mut blue, mut count) = (0u32, 0u32, 0u32, 0u32);
    // At most eight samples a side, so a huge picture stays quick.
    let (step_x, step_y) = (((x1 - x0) / 8).max(1), ((y1 - y0) / 8).max(1));
    let mut y = y0;
    while y < y1 {
        let mut x = x0;
        while x < x1 {
            let pixel = image.pixels[(y * image.width + x) as usize];
            let alpha = pixel >> 24;
            let mix = |shift: u32| (((pixel >> shift) & 255) * alpha + check * (255 - alpha)) / 255;
            red += mix(16);
            green += mix(8);
            blue += mix(0);
            count += 1;
            x += step_x;
        }
        y += step_y;
    }
    let count = count.max(1);
    0xFF00_0000 | (red / count) << 16 | (green / count) << 8 | (blue / count)
}

impl Viewer {
    pub fn new(path: Option<String>) -> Self {
        let mut viewer = Self { path: None, image: None, note: String::from("Open a picture from Files"), zoom: None,
            pan: (0, 0), grab: None, size: (0, 0) };
        match path {
            Some(path) => viewer.load(path),
            None => if let Some(first) = Self::pictures(&volume::home()).into_iter().next() { viewer.load(first) },
        }
        viewer
    }

    fn load(&mut self, path: String) {
        self.zoom = None;
        self.pan = (0, 0);
        self.image = match volume::load(&path).and_then(|bytes| image::decode(&bytes).map_err(|error| error.text().to_string())) {
            Ok(image) if image.width > 0 && image.height > 0 => Some(image),
            Ok(_) => { self.note = String::from("The picture is empty"); None }
            Err(error) => { self.note = error; None }
        };
        self.path = Some(path);
    }

    fn pictures(folder: &str) -> Vec<String> {
        let mut names: Vec<String> = volume::list(folder).unwrap_or_default().into_iter()
            .filter(|entry| !entry.is_dir && files::app_for(&entry.name) == AppKind::Viewer)
            .map(|entry| entry.name).collect();
        names.sort();
        names.into_iter().map(|name| files_view::join(folder, &name)).collect()
    }

    fn step(&mut self, forward: bool) -> Reply {
        let Some(path) = &self.path else { return Reply::Idle; };
        let all = Self::pictures(&files_view::parent(path));
        let Some(at) = all.iter().position(|entry| entry == path) else { return Reply::Idle; };
        let next = if forward { at + 1 } else { at + all.len() - 1 } % all.len();
        if next == at { return Reply::Idle; }
        self.load(all[next].clone());
        Reply::Redraw
    }

    fn view(&self) -> Rect { Rect::new(0, 0, self.size.0, self.size.1 - BAR) }

    /// Zoom in 1/1000 of the picture size.
    fn scale(&self) -> i64 {
        let Some(image) = &self.image else { return 1000; };
        if let Some(percent) = self.zoom { return percent as i64 * 10; }
        let view = self.view();
        ((view.width - 24) as i64 * 1000 / image.width as i64).min((view.height - 24) as i64 * 1000 / image.height as i64).clamp(1, 1000)
    }

    fn zoom_by(&mut self, larger: bool) -> Reply {
        let now = (self.scale() / 10) as i32;
        let next = if larger { STEPS.iter().find(|step| **step > now) } else { STEPS.iter().rev().find(|step| **step < now) };
        let Some(next) = next else { return Reply::Idle; };
        // Keep the middle of the view where it is.
        self.pan = (self.pan.0 * next / now.max(1), self.pan.1 * next / now.max(1));
        self.zoom = Some(*next);
        Reply::Redraw
    }

    fn tools(&self) -> [(Tool, Icon, Rect); 5] {
        let y = self.size.1 - BAR + 7;
        let left = self.size.0 / 2 - 100;
        let at = |index: i32| Rect::new(left + index * 41, y, 36, 34);
        [(Tool::Previous, Icon::ChevronLeft, at(0)), (Tool::Smaller, Icon::Minus, at(1)), (Tool::Fit, Icon::Maximize, at(2)),
            (Tool::Larger, Icon::Plus, at(3)), (Tool::Next, Icon::ChevronRight, at(4))]
    }

    fn act(&mut self, tool: Tool) -> Reply {
        match tool {
            Tool::Previous => self.step(false),
            Tool::Next => self.step(true),
            Tool::Smaller => self.zoom_by(false),
            Tool::Larger => self.zoom_by(true),
            Tool::Fit => {
                self.zoom = if self.zoom.is_none() { Some(100) } else { None };
                self.pan = (0, 0);
                Reply::Redraw
            }
        }
    }
}

impl WindowApp for Viewer {
    fn title(&self) -> String {
        match &self.path {
            Some(path) => format!("{} - Images", files_view::leaf(path)),
            None => String::from("Images"),
        }
    }

    fn paint(&mut self, surface: &mut Surface, _focused: bool) {
        self.size = (surface.width, surface.height);
        let view = self.view();
        surface.fill_rect(view, 0x7000_0000);
        let scale = self.scale();
        match &self.image {
            Some(image) => {
                let (width, height) = ((image.width as i64 * scale / 1000).max(1) as i32, (image.height as i64 * scale / 1000).max(1) as i32);
                let target = Rect::new(view.width / 2 + self.pan.0 - width / 2, view.height / 2 + self.pan.1 - height / 2, width, height);
                let shown = target.intersect(&view);
                let source = |at: i32, extent: i32, size: u32| (at as i64 * size as i64 / extent as i64) as u32;
                for y in shown.y..shown.bottom() {
                    let y0 = source(y - target.y, height, image.height);
                    let y1 = source(y - target.y + 1, height, image.height).max(y0 + 1);
                    for x in shown.x..shown.right() {
                        let x0 = source(x - target.x, width, image.width);
                        let x1 = source(x - target.x + 1, width, image.width).max(x0 + 1);
                        let check = if (x / 8 + y / 8) & 1 == 0 { 0x40 } else { 0x58 };
                        surface.pixels[(y * surface.width + x) as usize] = sample(image, x0, y0, x1, y1, check);
                    }
                }
            }
            None => {
                crate::gfx::icons::centred(surface, Icon::Image, Rect::new(view.x, view.y, view.width, view.height - 60), 72, tokens::TRACK_HIGH);
                widgets::label(surface, font::ui(), Rect::new(view.x, view.y + 50, view.width, view.height), &self.note, tokens::SECONDARY);
            }
        }
        surface.fill_rect(Rect::new(0, view.bottom(), view.width, 1), tokens::HAIRLINE);
        for (_, icon, rect) in self.tools() { widgets::icon_button(surface, rect, icon, "", Look::Normal); }
        if let Some(image) = &self.image {
            let info = format!("{} x {}", image.width, image.height);
            font::draw(surface, font::small(), 16, view.bottom() + 15, &info, tokens::SECONDARY);
            font::draw_right(surface, font::small(), view.width - 16, view.bottom() + 15, &format!("{}%", scale / 10), tokens::SECONDARY);
        }
    }

    fn key(&mut self, key: Key) -> Reply {
        match key {
            Key::Left | Key::PageUp => self.step(false),
            Key::Right | Key::PageDown | Key::Char(b' ') => self.step(true),
            Key::Char(b'+' | b'=') | Key::Up => self.zoom_by(true),
            Key::Char(b'-') | Key::Down => self.zoom_by(false),
            Key::Char(b'0' | b'f') | Key::Home => self.act(Tool::Fit),
            _ => Reply::Idle,
        }
    }

    fn press(&mut self, x: i32, y: i32, double: bool) -> Reply {
        if let Some((tool, _, _)) = self.tools().into_iter().find(|(_, _, rect)| rect.contains(x, y)) { return self.act(tool); }
        if !self.view().contains(x, y) || self.image.is_none() { return Reply::Idle; }
        if double { return self.act(Tool::Fit); }
        self.grab = Some((x - self.pan.0, y - self.pan.1));
        Reply::Idle
    }

    fn drag(&mut self, x: i32, y: i32) -> Reply {
        let Some((from_x, from_y)) = self.grab else { return Reply::Idle; };
        let next = (x - from_x, y - from_y);
        Reply::redraw(core::mem::replace(&mut self.pan, next) != next)
    }

    fn release(&mut self) -> Reply { self.grab = None; Reply::Idle }

    fn wheel(&mut self, delta: i32) -> Reply { self.zoom_by(delta > 0) }
}
