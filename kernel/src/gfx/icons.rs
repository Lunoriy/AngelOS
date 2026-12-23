//! Vector icons for the desktop, drawn as anti-aliased strokes.
//!
//! An icon is a short list of shapes on a 24x24 grid. Every coordinate is in
//! tenths of a grid unit, so `120` is the middle, and the same icon renders at
//! any pixel size. Coverage comes from a 4x4 sample grid and integer distance
//! tests only: there is no floating point and no bitmap to keep in sync.

use super::font::blend_ink;
use super::{Rect, Surface};

/// One stroke or fill. Coordinates run from 0 to 240 on both axes.
#[derive(Clone, Copy)]
pub enum Shape {
    /// A line with round caps.
    Line(i32, i32, i32, i32),
    /// A circle outline: centre and radius.
    Ring(i32, i32, i32),
    /// A filled circle.
    Dot(i32, i32, i32),
    /// A rounded rectangle outline: x, y, width, height, corner radius.
    Frame(i32, i32, i32, i32, i32),
    /// A filled rounded rectangle.
    Box(i32, i32, i32, i32, i32),
    /// The part of a circle outline above (`true`) or below its centre line.
    Arc(i32, i32, i32, bool),
}

use Shape::{Arc, Box, Dot, Frame, Line, Ring};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Angel, Terminal, Folder, File, Image, Text, Settings, Calculator, Monitor, Calendar,
    Notes, Mines, Puzzle, Snake, Paint, Power, Restart, Logout, Close, Maximize, Restore,
    Volume, Mute, Bell, BellOff, Gauge, Network, Search, ChevronRight, ChevronLeft, ChevronDown,
    Up, Plus, Minus, Check, User, Info, Display, Flag, Trash, Save, Play, Copy, Pencil, Refresh,
    Float, Clock, Grid, Archive, Lock, Star, StarFull, Bookmark, Moon, Sun, ChevronUp,
}

impl Icon {
    pub fn shapes(self) -> &'static [Shape] {
        match self {
            // A halo over a pair of wings.
            Icon::Angel => &[Ring(120, 62, 30), Line(120, 110, 120, 196),
                Line(120, 130, 40, 100), Line(40, 100, 62, 150), Line(62, 150, 120, 172),
                Line(120, 130, 200, 100), Line(200, 100, 178, 150), Line(178, 150, 120, 172)],
            Icon::Terminal => &[Frame(26, 40, 188, 160, 26), Line(66, 92, 98, 120),
                Line(98, 120, 66, 148), Line(118, 150, 166, 150)],
            Icon::Folder => &[Line(30, 70, 30, 178), Line(30, 178, 44, 192), Line(44, 192, 196, 192),
                Line(196, 192, 210, 178), Line(210, 178, 210, 92), Line(210, 92, 196, 78),
                Line(196, 78, 124, 78), Line(124, 78, 102, 52), Line(102, 52, 46, 52), Line(46, 52, 30, 70)],
            Icon::File => &[Line(60, 30, 140, 30), Line(140, 30, 190, 80), Line(190, 80, 190, 210),
                Line(190, 210, 60, 210), Line(60, 210, 60, 30), Line(140, 30, 140, 80), Line(140, 80, 190, 80)],
            Icon::Text => &[Line(60, 30, 140, 30), Line(140, 30, 190, 80), Line(190, 80, 190, 210),
                Line(190, 210, 60, 210), Line(60, 210, 60, 30), Line(90, 110, 160, 110),
                Line(90, 142, 160, 142), Line(90, 174, 134, 174)],
            Icon::Image => &[Frame(28, 40, 184, 160, 24), Dot(84, 92, 16), Line(36, 178, 96, 128),
                Line(96, 128, 130, 158), Line(130, 158, 164, 116), Line(164, 116, 206, 160)],
            Icon::Settings => &[Line(34, 70, 116, 70), Ring(142, 70, 24), Line(168, 70, 206, 70),
                Line(34, 170, 72, 170), Ring(98, 170, 24), Line(124, 170, 206, 170)],
            Icon::Calculator => &[Frame(48, 26, 144, 188, 24), Line(80, 68, 160, 68), Dot(82, 114, 9),
                Dot(120, 114, 9), Dot(158, 114, 9), Dot(82, 146, 9), Dot(120, 146, 9), Dot(158, 146, 9),
                Dot(82, 178, 9), Dot(120, 178, 9), Dot(158, 178, 9)],
            Icon::Monitor => &[Line(24, 124, 70, 124), Line(70, 124, 98, 56), Line(98, 56, 138, 188),
                Line(138, 188, 164, 124), Line(164, 124, 216, 124)],
            Icon::Calendar => &[Frame(34, 46, 172, 160, 24), Line(34, 96, 206, 96), Line(80, 28, 80, 62),
                Line(160, 28, 160, 62), Dot(82, 134, 9), Dot(120, 134, 9), Dot(158, 134, 9),
                Dot(82, 170, 9), Dot(120, 170, 9)],
            Icon::Notes => &[Frame(44, 34, 152, 176, 22), Line(78, 84, 162, 84), Line(78, 120, 162, 120),
                Line(78, 156, 126, 156)],
            Icon::Mines => &[Ring(120, 124, 54), Line(120, 40, 120, 70), Line(120, 178, 120, 208),
                Line(36, 124, 66, 124), Line(174, 124, 204, 124), Line(62, 66, 82, 86),
                Line(178, 66, 158, 86), Line(62, 182, 82, 162), Line(178, 182, 158, 162), Dot(102, 106, 12)],
            Icon::Puzzle => &[Frame(32, 32, 80, 80, 16), Frame(128, 32, 80, 80, 16),
                Frame(32, 128, 80, 80, 16), Box(128, 128, 80, 80, 16)],
            Icon::Snake => &[Line(40, 180, 100, 180), Line(100, 180, 100, 120), Line(100, 120, 164, 120),
                Line(164, 120, 164, 64), Line(40, 180, 40, 150), Dot(164, 58, 18), Dot(196, 176, 13)],
            Icon::Paint => &[Line(196, 40, 112, 128), Line(112, 128, 92, 120), Ring(74, 164, 30),
                Line(44, 194, 100, 182)],
            Icon::Power => &[Line(120, 34, 120, 112), Line(76, 66, 54, 92), Line(54, 92, 46, 128),
                Line(46, 128, 56, 164), Line(56, 164, 84, 192), Line(84, 192, 120, 202),
                Line(120, 202, 156, 192), Line(156, 192, 184, 164), Line(184, 164, 194, 128),
                Line(194, 128, 186, 92), Line(186, 92, 164, 66)],
            Icon::Restart | Icon::Refresh => &[Line(192, 100, 172, 66), Line(172, 66, 136, 46),
                Line(136, 46, 96, 50), Line(96, 50, 62, 76), Line(62, 76, 46, 114), Line(46, 114, 54, 156),
                Line(54, 156, 82, 188), Line(82, 188, 122, 198), Line(122, 198, 162, 186),
                Line(162, 186, 188, 156), Line(196, 52, 194, 102), Line(194, 102, 146, 98)],
            Icon::Logout => &[Line(110, 40, 46, 40), Line(46, 40, 46, 200), Line(46, 200, 110, 200),
                Line(96, 120, 204, 120), Line(204, 120, 164, 80), Line(204, 120, 164, 160)],
            Icon::Close => &[Line(68, 68, 172, 172), Line(172, 68, 68, 172)],
            Icon::Maximize => &[Frame(60, 60, 120, 120, 14)],
            Icon::Restore => &[Frame(54, 84, 102, 102, 12), Line(92, 54, 174, 54), Line(174, 54, 186, 66),
                Line(186, 66, 186, 148)],
            Icon::Float => &[Frame(30, 44, 180, 152, 18), Box(104, 104, 88, 76, 12)],
            Icon::Volume => &[Line(36, 96, 36, 144), Line(36, 96, 70, 96), Line(70, 96, 112, 58),
                Line(112, 58, 112, 182), Line(112, 182, 70, 144), Line(70, 144, 36, 144),
                Line(146, 94, 158, 120), Line(158, 120, 146, 146), Line(174, 66, 196, 104),
                Line(196, 104, 196, 136), Line(196, 136, 174, 174)],
            Icon::Mute => &[Line(36, 96, 36, 144), Line(36, 96, 70, 96), Line(70, 96, 112, 58),
                Line(112, 58, 112, 182), Line(112, 182, 70, 144), Line(70, 144, 36, 144),
                Line(150, 96, 202, 148), Line(202, 96, 150, 148)],
            Icon::Bell => &[Arc(120, 104, 58, true), Line(62, 104, 58, 150), Line(58, 150, 40, 172),
                Line(40, 172, 200, 172), Line(200, 172, 182, 150), Line(182, 150, 178, 104),
                Line(100, 200, 140, 200)],
            Icon::BellOff => &[Arc(120, 104, 58, true), Line(62, 104, 58, 150), Line(58, 150, 40, 172),
                Line(40, 172, 200, 172), Line(200, 172, 182, 150), Line(182, 150, 178, 104),
                Line(100, 200, 140, 200), Line(36, 36, 206, 206)],
            Icon::Gauge => &[Arc(120, 150, 88, true), Line(32, 150, 40, 184), Line(208, 150, 200, 184),
                Line(120, 150, 160, 96), Dot(120, 150, 14)],
            Icon::Network => &[Ring(120, 120, 88), Line(32, 120, 208, 120), Line(120, 32, 86, 76),
                Line(86, 76, 86, 164), Line(86, 164, 120, 208), Line(120, 32, 154, 76),
                Line(154, 76, 154, 164), Line(154, 164, 120, 208)],
            Icon::Search => &[Ring(106, 106, 62), Line(152, 152, 202, 202)],
            Icon::ChevronRight => &[Line(94, 60, 154, 120), Line(154, 120, 94, 180)],
            Icon::ChevronLeft => &[Line(146, 60, 86, 120), Line(86, 120, 146, 180)],
            Icon::ChevronDown => &[Line(60, 94, 120, 154), Line(120, 154, 180, 94)],
            Icon::ChevronUp => &[Line(60, 154, 120, 94), Line(120, 94, 180, 154)],
            Icon::Lock => &[Box(56, 108, 128, 96, 18), Arc(120, 92, 40, true), Line(80, 92, 80, 112), Line(160, 92, 160, 112)],
            Icon::Star => &[Line(120, 34, 146, 92), Line(146, 92, 208, 98), Line(208, 98, 162, 140), Line(162, 140, 176, 202),
                Line(176, 202, 120, 170), Line(120, 170, 64, 202), Line(64, 202, 78, 140), Line(78, 140, 32, 98),
                Line(32, 98, 94, 92), Line(94, 92, 120, 34)],
            Icon::StarFull => &[Line(120, 34, 146, 92), Line(146, 92, 208, 98), Line(208, 98, 162, 140), Line(162, 140, 176, 202),
                Line(176, 202, 120, 170), Line(120, 170, 64, 202), Line(64, 202, 78, 140), Line(78, 140, 32, 98),
                Line(32, 98, 94, 92), Line(94, 92, 120, 34), Dot(120, 126, 42), Line(120, 50, 120, 110), Line(52, 106, 188, 106),
                Line(80, 184, 110, 150), Line(160, 184, 130, 150), Line(108, 88, 132, 88)],
            Icon::Bookmark => &[Line(66, 34, 174, 34), Line(174, 34, 174, 206), Line(174, 206, 120, 162), Line(120, 162, 66, 206), Line(66, 206, 66, 34)],
            Icon::Moon => &[Line(104, 38, 66, 62), Line(66, 62, 44, 104), Line(44, 104, 50, 150), Line(50, 150, 82, 188),
                Line(82, 188, 128, 200), Line(128, 200, 172, 184), Line(172, 184, 200, 146), Line(200, 146, 152, 146),
                Line(152, 146, 114, 122), Line(114, 122, 98, 84), Line(98, 84, 104, 38)],
            Icon::Sun => &[Ring(120, 120, 42), Line(120, 28, 120, 48), Line(120, 192, 120, 212), Line(28, 120, 48, 120), Line(192, 120, 212, 120),
                Line(55, 55, 69, 69), Line(171, 171, 185, 185), Line(185, 55, 171, 69), Line(69, 171, 55, 185)],
            Icon::Up => &[Line(120, 48, 120, 194), Line(120, 48, 62, 106), Line(120, 48, 178, 106)],
            Icon::Plus => &[Line(120, 54, 120, 186), Line(54, 120, 186, 120)],
            Icon::Minus => &[Line(54, 120, 186, 120)],
            Icon::Check => &[Line(48, 126, 98, 174), Line(98, 174, 194, 70)],
            Icon::User => &[Ring(120, 84, 42), Arc(120, 206, 76, true)],
            Icon::Info => &[Ring(120, 120, 88), Line(120, 112, 120, 168), Dot(120, 78, 11)],
            Icon::Display => &[Frame(26, 40, 188, 126, 20), Line(120, 166, 120, 204), Line(78, 204, 162, 204)],
            Icon::Flag => &[Line(74, 34, 74, 208), Line(74, 44, 182, 78), Line(182, 78, 74, 116)],
            Icon::Trash => &[Line(40, 64, 200, 64), Line(94, 64, 94, 38), Line(94, 38, 146, 38),
                Line(146, 38, 146, 64), Line(58, 64, 68, 206), Line(68, 206, 172, 206),
                Line(172, 206, 182, 64), Line(102, 100, 104, 170), Line(138, 100, 136, 170)],
            Icon::Save => &[Frame(36, 36, 168, 168, 22), Line(80, 36, 80, 88), Line(80, 88, 156, 88),
                Line(156, 88, 156, 36), Frame(76, 130, 88, 74, 8)],
            Icon::Play => &[Line(82, 50, 186, 120), Line(186, 120, 82, 190), Line(82, 190, 82, 50)],
            Icon::Copy => &[Frame(82, 82, 122, 122, 20), Line(52, 158, 38, 144), Line(38, 144, 38, 52),
                Line(38, 52, 52, 38), Line(52, 38, 144, 38), Line(144, 38, 158, 52)],
            Icon::Pencil => &[Line(44, 196, 54, 150), Line(54, 150, 164, 40), Line(164, 40, 200, 76),
                Line(200, 76, 90, 186), Line(90, 186, 44, 196), Line(136, 68, 172, 104)],
            Icon::Clock => &[Ring(120, 120, 88), Line(120, 66, 120, 120), Line(120, 120, 158, 142)],
            Icon::Grid => &[Box(38, 38, 40, 40, 10), Box(100, 38, 40, 40, 10), Box(162, 38, 40, 40, 10),
                Box(38, 100, 40, 40, 10), Box(100, 100, 40, 40, 10), Box(162, 100, 40, 40, 10),
                Box(38, 162, 40, 40, 10), Box(100, 162, 40, 40, 10), Box(162, 162, 40, 40, 10)],
            Icon::Archive => &[Frame(30, 44, 180, 46, 12), Line(44, 90, 44, 182), Line(44, 182, 58, 196),
                Line(58, 196, 182, 196), Line(182, 196, 196, 182), Line(196, 182, 196, 90),
                Line(98, 126, 142, 126)],
        }
    }
}

/// Sample positions per pixel edge.
const SAMPLES: i32 = 4;

/// Squared distance test against a segment, all values in the same scale.
fn near_segment(px: i64, py: i64, ax: i64, ay: i64, bx: i64, by: i64, reach: i64) -> bool {
    if px < ax.min(bx) - reach || px > ax.max(bx) + reach
        || py < ay.min(by) - reach || py > ay.max(by) + reach {
        return false;
    }
    let (dx, dy) = (bx - ax, by - ay);
    let (qx, qy) = (px - ax, py - ay);
    let length = dx * dx + dy * dy;
    let dot = qx * dx + qy * dy;
    if length == 0 || dot <= 0 {
        return qx * qx + qy * qy <= reach * reach;
    }
    if dot >= length {
        let (rx, ry) = (px - bx, py - by);
        return rx * rx + ry * ry <= reach * reach;
    }
    let cross = qx * dy - qy * dx;
    // Large icons push the squares past 64 bits.
    cross as i128 * cross as i128 <= (reach * reach) as i128 * length as i128
}

/// True when a point is inside a rounded rectangle.
fn in_round(px: i64, py: i64, x: i64, y: i64, w: i64, h: i64, r: i64) -> bool {
    if px < x || py < y || px > x + w || py > y + h {
        return false;
    }
    let cx = px.clamp(x + r, (x + w - r).max(x + r));
    let cy = py.clamp(y + r, (y + h - r).max(y + r));
    let (dx, dy) = (px - cx, py - cy);
    dx * dx + dy * dy <= r * r
}

fn hits(shape: Shape, px: i64, py: i64, scale: i64, half: i64) -> bool {
    let s = |value: i32| value as i64 * scale;
    let ring = |cx: i32, cy: i32, r: i32| {
        let (dx, dy) = (px - s(cx), py - s(cy));
        let distance = dx * dx + dy * dy;
        let outer = s(r) + half;
        let inner = (s(r) - half).max(0);
        distance <= outer * outer && distance >= inner * inner
    };
    match shape {
        Line(ax, ay, bx, by) => near_segment(px, py, s(ax), s(ay), s(bx), s(by), half),
        Ring(cx, cy, r) => ring(cx, cy, r),
        Arc(cx, cy, r, top) => ring(cx, cy, r) && (if top { py <= s(cy) } else { py >= s(cy) }),
        Dot(cx, cy, r) => {
            let (dx, dy) = (px - s(cx), py - s(cy));
            dx * dx + dy * dy <= s(r) * s(r)
        }
        Box(x, y, w, h, r) => in_round(px, py, s(x), s(y), s(w), s(h), s(r)),
        Frame(x, y, w, h, r) => {
            in_round(px, py, s(x) - half, s(y) - half, s(w) + 2 * half, s(h) + 2 * half, s(r) + half)
                && !in_round(px, py, s(x) + half, s(y) + half, s(w) - 2 * half, s(h) - 2 * half,
                    (s(r) - half).max(0))
        }
    }
}

/// Draw an icon into a `size` x `size` square. `weight` is the stroke width in
/// tenths of a pixel; 16 suits 16..20 px icons, 22 suits larger ones.
pub fn draw_weight(surface: &mut Surface, icon: Icon, x: i32, y: i32, size: i32, weight: i32, color: u32) {
    if size <= 0 {
        return;
    }
    // Work in a space where one grid tenth is `size * 2 * SAMPLES` and one
    // pixel is `240 * 2 * SAMPLES`; both are integers for every size.
    let scale = (size * 2 * SAMPLES) as i64;
    let pixel = (240 * 2 * SAMPLES) as i64;
    let half = (pixel * weight as i64 / 20).max(1);
    let shapes = icon.shapes();
    let area = Rect::new(x, y, size, size).intersect(&Rect::new(0, 0, surface.width, surface.height));
    let ink = (color >> 24) & 0xFF;
    for py in area.y..area.bottom() {
        for px in area.x..area.right() {
            let mut covered = 0;
            for sample_y in 0..SAMPLES {
                let sy = (py - y) as i64 * pixel + (sample_y * 2 + 1) as i64 * 240;
                for sample_x in 0..SAMPLES {
                    let sx = (px - x) as i64 * pixel + (sample_x * 2 + 1) as i64 * 240;
                    if shapes.iter().any(|shape| hits(*shape, sx, sy, scale, half)) {
                        covered += 1;
                    }
                }
            }
            if covered > 0 {
                let alpha = (covered * 255 / (SAMPLES * SAMPLES)) as u32 * ink / 255;
                let index = py as usize * surface.width as usize + px as usize;
                surface.pixels[index] = blend_ink(surface.pixels[index], color, alpha as u8);
            }
        }
    }
    surface.invalidate(area);
}

/// Draw an icon with the stroke that suits its size.
pub fn draw(surface: &mut Surface, icon: Icon, x: i32, y: i32, size: i32, color: u32) {
    let weight = if size <= 20 { 15 } else { 15 + (size - 20) / 3 };
    draw_weight(surface, icon, x, y, size, weight, color);
}

/// Draw an icon centred in a rectangle.
pub fn centred(surface: &mut Surface, icon: Icon, rect: Rect, size: i32, color: u32) {
    draw(surface, icon, rect.x + (rect.width - size) / 2, rect.y + (rect.height - size) / 2, size, color);
}
