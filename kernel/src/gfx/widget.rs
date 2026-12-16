use super::{tokens, Rect, Surface};
#[path = "../terminal/font8x16.rs"]
mod font8x16;

pub fn glass(surface: &mut Surface, radius: i32, alpha: u8) {
    surface.pixels.fill(0);
    let tint = ((alpha as u32) << 24) | (tokens::GLASS_TINT & 0x00ff_ffff);
    let area = Rect::new(0, 0, surface.width, surface.height);
    if radius == 0 { surface.fill_rect(area, tint); }
    else { surface.fill_round_rect(area, radius, tint); }
}

pub fn text(surface: &mut Surface, x: i32, y: i32, value: &str, color: u32) {
    let mut at = x;
    for byte in value.bytes() {
        if at + 8 > surface.width { break; }
        let glyph = font8x16::glyph(if byte.is_ascii() { byte } else { b'?' });
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..8 {
                if bits & (0x80 >> column) != 0 {
                    surface.put(at + column, y + row as i32, color);
                }
            }
        }
        at += 8;
    }
}
