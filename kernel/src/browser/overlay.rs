//! What the browser draws over a page: scroll bar, lists, video controls.

use super::face::{Family, Font, PX};
use super::paint::{plate, polygon, Canvas, Painter};
use alloc::format;
use alloc::string::String;

/// Height of one row of an open list.
pub const ROW: i32 = 28;
const GLASS: u32 = 0xE61A_1A1A;
const INK: u32 = 0xFFF2_F2F2;
const FAINT: u32 = 0x33FF_FFFF;
/// Height of the control strip of a video.
const STRIP: i32 = 44;

pub enum Video<'a> { Waiting, Loading, Failed(&'a str), Loaded { playing: bool, position: u64, duration: u64 } }

fn font(size: i32, bold: bool) -> Font { Font { family: Family::Sans, bold, italic: false, size: size * PX, letter_spacing: 0 } }

/// Top and length of the scroll bar thumb.
pub fn thumb(view: i32, scroll: i32, height: i32) -> (i32, i32) {
    let length = ((view as i64 * view as i64 / height.max(1) as i64) as i32).clamp(36.min(view), view);
    let room = (height - view).max(1) as i64;
    ((scroll as i64 * (view - length) as i64 / room) as i32, length)
}

pub fn scroll_bar(canvas: &mut Canvas, scroll: i32, height: i32, wide: bool) {
    if height <= canvas.height { return; }
    let (top, length) = thumb(canvas.height, scroll, height);
    let width = if wide { 8 } else { 5 };
    let x = canvas.width - width - 3;
    // A light rim keeps the thumb visible on dark and on light pages.
    plate(canvas, (x - 1, top + 2, width + 2, length - 4), width / 2 + 1, 0x59FF_FFFF);
    plate(canvas, (x, top + 3, width, length - 6), width / 2, if wide { 0xB330_3030 } else { 0x8030_3030 });
}

/// Mark a found text.
pub fn mark(canvas: &mut Canvas, area: (i32, i32, i32, i32), current: bool) {
    plate(canvas, (area.0 - 1, area.1, area.2 + 2, area.3), 3, if current { 0x8C00_0000 } else { 0x4080_8080 });
    if current { plate(canvas, (area.0 - 1, area.1 + area.3, area.2 + 2, 2), 0, 0xFF80_8080); }
}

/// Row of a list under a point.
pub fn row(area: (i32, i32, i32, i32), x: i32, y: i32) -> Option<usize> {
    if x < area.0 || x >= area.0 + area.2 || y < area.1 + 4 || y >= area.1 + area.3 - 4 { return None; }
    Some(((y - area.1 - 4) / ROW) as usize)
}

pub fn list<'a>(canvas: &mut Canvas, painter: &mut Painter, area: (i32, i32, i32, i32), rows: impl Iterator<Item = &'a str>, at: usize) {
    let (x, y, w, h) = area;
    plate(canvas, (x - 1, y - 1, w + 2, h + 2), 9, 0x40FF_FFFF);
    plate(canvas, area, 8, 0xFA1A_1A1A);
    for (index, text) in rows.take(((h - 8) / ROW) as usize).enumerate() {
        let top = y + 4 + index as i32 * ROW;
        if index == at { plate(canvas, (x + 4, top, w - 8, ROW), 6, FAINT); }
        let mut line = String::from(text);
        while painter.fonts.width(&font(13, false), &line) > (w - 24) * PX && line.pop().is_some() {}
        painter.label(canvas, x + 12, top + 19, &line, &font(13, false), INK);
    }
}

fn clock(time: u64) -> String { format!("{}:{:02}", time / 60_000, time / 1000 % 60) }

fn track(area: (i32, i32, i32, i32)) -> (i32, i32) { (area.0 + 52, (area.2 - 52 - 104).max(20)) }

/// True for points on the time line of a video.
pub fn on_track(area: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    let (left, width) = track(area);
    area.2 >= 200 && y >= area.1 + area.3 - STRIP && x >= left - 6 && x < left + width + 6
}

/// Position on the time line in 1/1000.
pub fn track_share(area: (i32, i32, i32, i32), x: i32) -> i32 {
    let (left, width) = track(area);
    ((x - left).clamp(0, width) as i64 * 1000 / width as i64) as i32
}

pub fn video(canvas: &mut Canvas, painter: &mut Painter, area: (i32, i32, i32, i32), state: &Video, over: bool, controls: bool) {
    let (x, y, w, h) = area;
    let middle = (x + w / 2, y + h / 2);
    let note = |canvas: &mut Canvas, painter: &mut Painter, text: &str| {
        let width = painter.fonts.width(&font(13, false), text) / PX;
        plate(canvas, (middle.0 - width / 2 - 14, middle.1 - 16, width + 28, 32), 10, GLASS);
        painter.label(canvas, middle.0 - width / 2, middle.1 + 5, text, &font(13, false), INK);
    };
    match state {
        Video::Loading => note(canvas, painter, "Loading video"),
        Video::Failed(error) => note(canvas, painter, &format!("Cannot play: {}", error)),
        Video::Waiting | Video::Loaded { playing: false, .. } => {
            plate(canvas, (middle.0 - 32, middle.1 - 32, 64, 64), 32, GLASS);
            polygon(canvas, &[(middle.0 - 9, middle.1 - 14), (middle.0 + 15, middle.1), (middle.0 - 9, middle.1 + 14)], INK);
        }
        _ => {}
    }
    let Video::Loaded { playing, position, duration } = state else { return; };
    if w < 200 || h < 80 || !(over || (controls && !playing)) { return; }
    let top = y + h - STRIP;
    plate(canvas, (x + 6, top, w - 12, STRIP - 6), 10, GLASS);
    let (cx, cy) = (x + 28, top + (STRIP - 6) / 2);
    if *playing {
        plate(canvas, (cx - 6, cy - 7, 4, 14), 1, INK);
        plate(canvas, (cx + 2, cy - 7, 4, 14), 1, INK);
    } else {
        polygon(canvas, &[(cx - 5, cy - 8), (cx + 8, cy), (cx - 5, cy + 8)], INK);
    }
    let (left, width) = track(area);
    let at = (*position as i64 * width as i64 / (*duration).max(1) as i64) as i32;
    plate(canvas, (left, cy - 2, width, 4), 2, FAINT);
    plate(canvas, (left, cy - 2, at, 4), 2, INK);
    plate(canvas, (left + at - 6, cy - 6, 12, 12), 6, INK);
    painter.label(canvas, left + width + 14, cy + 4, &format!("{} / {}", clock(*position), clock(*duration)), &font(12, false), INK);
}
