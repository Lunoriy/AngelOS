//! Prepare the login wallpaper once, before the form starts accepting input.

use alloc::vec::Vec;

use crate::gfx::{blur_region, tokens, Rect, Surface};

use super::palette;

const SCALE: usize = 4;
const BLUR_RADIUS: i32 = tokens::BLUR_RADIUS / SCALE as i32;

pub(super) struct Backdrop {
    pixels: Vec<u32>,
    width: usize,
    height: usize,
}

impl Backdrop {
    /// Sample the monochrome wallpaper surface directly, below all boot UI.
    pub(super) fn from_wallpaper(wallpaper: &Surface) -> Option<Self> {
        let (source_width, source_height) = (wallpaper.width as usize, wallpaper.height as usize);
        let width = source_width.div_ceil(SCALE);
        let height = source_height.div_ceil(SCALE);
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(width * height).ok()?;
        for y in 0..height {
            let sy = (y * SCALE + SCALE / 2).min(source_height - 1);
            let row = &wallpaper.pixels[sy * source_width..][..source_width];
            for x in 0..width {
                let sx = (x * SCALE + SCALE / 2).min(source_width - 1);
                pixels.push(row[sx]);
            }
        }
        let rect = Rect::new(0, 0, width as i32, height as i32);
        let mut scratch = Vec::new();
        if blur_region(&mut pixels, rect.width, rect, BLUR_RADIUS, &mut scratch) == 0 {
            return None;
        }
        Some(Self { pixels, width, height })
    }

    /// Interpolate the low resolution blur into the opaque login surface.
    /// Its pixels stay in place for input redraws and the fade to the desktop.
    pub(super) fn paint(&self, veil: &mut Surface) {
        let width = veil.width as usize;
        for (y, row) in veil.pixels.chunks_exact_mut(width).enumerate() {
            // Samples come from the centres of the 4x4 blocks. Clamp the
            // interpolation at the edges, including partial blocks.
            let y = y.saturating_sub(SCALE / 2);
            let y0 = (y / SCALE).min(self.height - 1);
            let y1 = (y0 + 1).min(self.height - 1);
            let fy = (y % SCALE) as u32;
            let top = &self.pixels[y0 * self.width..][..self.width];
            let bottom = &self.pixels[y1 * self.width..][..self.width];
            for (x, pixel) in row.iter_mut().enumerate() {
                let x = x.saturating_sub(SCALE / 2);
                let x0 = (x / SCALE).min(self.width - 1);
                let x1 = (x0 + 1).min(self.width - 1);
                let fx = (x % SCALE) as u32;
                let a = interpolate(top[x0] & 255, top[x1] & 255, fx);
                let b = interpolate(bottom[x0] & 255, bottom[x1] & 255, fx);
                let value = interpolate(a, b, fy);
                const DIVISOR: u32 = (SCALE * SCALE * 100) as u32;
                let shade = (value * (100 - u32::from(palette::DARKEN_PERCENT))
                    + DIVISOR / 2) / DIVISOR;
                *pixel = 0xFF00_0000 | shade * 0x01_0101;
            }
        }
    }
}

fn interpolate(a: u32, b: u32, weight: u32) -> u32 {
    a * (SCALE as u32 - weight) + b * weight
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gfx::{blend, Compositor};

    #[test]
    fn wallpaper_edges_are_softened_and_remain_visible_through_glass() {
        let (width, height) = (103, 19);
        let mut compositor = Compositor::new(width, height, 0).unwrap();
        let desktop = compositor.add_surface(width, height).unwrap();
        let veil = compositor.add_surface(width, height).unwrap();
        let wallpaper = compositor.surface_mut(desktop).unwrap();
        wallpaper.fill_rect(Rect::new(52, 0, 51, height), 0xFFFF_FFFF);
        let backdrop = Backdrop::from_wallpaper(wallpaper).unwrap();
        assert_eq!(wallpaper.pixel(51, 9), 0);
        assert_eq!(wallpaper.pixel(52, 9), 0xFFFF_FFFF);

        let surface = compositor.surface_mut(veil).unwrap();
        backdrop.paint(surface);
        assert_eq!(surface.pixel(0, 9), 0xFF00_0000);
        assert_eq!(surface.pixel(102, 9), 0xFF99_9999);
        let left = surface.pixel(48, 9);
        let right = surface.pixel(56, 9);
        assert!(left > 0xFF00_0000 && left < right && right < 0xFF99_9999);
        assert!(blend(left, super::super::CARD_COLOR) < blend(right, super::super::CARD_COLOR));
        for pixel in &surface.pixels {
            assert_eq!(*pixel, 0xFF00_0000 | (pixel & 255) * 0x01_0101);
        }
    }
}
