//! YUV420p frame output and RGB/BGRA conversion.

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone)]
pub struct YuvFrame {
    pub width: usize,
    pub height: usize,
    pub y: Vec<u8>,
    pub u: Vec<u8>,
    pub v: Vec<u8>,
}

impl YuvFrame {
    pub fn new(width: usize, height: usize, y: Vec<u8>, u: Vec<u8>, v: Vec<u8>) -> Self {
        Self { width, height, y, u, v }
    }

    pub fn raw_yuv420p(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.y.len() + self.u.len() + self.v.len());
        out.extend_from_slice(&self.y);
        out.extend_from_slice(&self.u);
        out.extend_from_slice(&self.v);
        out
    }

    /// BT.601 limited range YUV to RGB, matching the common 8-bit H.264 formula.
    pub fn yuv_to_rgb(y: u8, u: u8, v: u8) -> [u8; 3] {
        let yy = y as i32 - 16;
        let uu = u as i32 - 128;
        let vv = v as i32 - 128;
        let r = (298 * yy + 409 * vv + 128) >> 8;
        let g = (298 * yy - 100 * uu - 208 * vv + 128) >> 8;
        let b = (298 * yy + 516 * uu + 128) >> 8;
        [
            r.clamp(0, 255) as u8,
            g.clamp(0, 255) as u8,
            b.clamp(0, 255) as u8,
        ]
    }

    pub fn to_rgb(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.width * self.height * 3];
        let cw = self.width / 2;
        for row in 0..self.height {
            let y_row = row * self.width;
            let c_row = (row / 2) * cw;
            for col in 0..self.width {
                let y = self.y[y_row + col];
                let u = self.u.get(c_row + col / 2).copied().unwrap_or(128);
                let v = self.v.get(c_row + col / 2).copied().unwrap_or(128);
                let rgb = Self::yuv_to_rgb(y, u, v);
                let o = (row * self.width + col) * 3;
                out[o] = rgb[0];
                out[o + 1] = rgb[1];
                out[o + 2] = rgb[2];
            }
        }
        out
    }

    pub fn to_bgra(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.width * self.height * 4];
        let cw = self.width / 2;
        for row in 0..self.height {
            let y_row = row * self.width;
            let c_row = (row / 2) * cw;
            for col in 0..self.width {
                let y = self.y[y_row + col];
                let u = self.u.get(c_row + col / 2).copied().unwrap_or(128);
                let v = self.v.get(c_row + col / 2).copied().unwrap_or(128);
                let rgb = Self::yuv_to_rgb(y, u, v);
                let o = (row * self.width + col) * 4;
                out[o] = rgb[2];
                out[o + 1] = rgb[1];
                out[o + 2] = rgb[0];
                out[o + 3] = 255;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgb_and_bgra_conversion() {
        assert_eq!(YuvFrame::yuv_to_rgb(16, 128, 128), [0, 0, 0]);
        assert_eq!(YuvFrame::yuv_to_rgb(235, 128, 128), [255, 255, 255]);
        let f = YuvFrame::new(2, 2, vec![81, 81, 81, 81], vec![90], vec![240]);
        let rgb = f.to_rgb();
        assert_eq!(rgb.len(), 12);
        let bgra = f.to_bgra();
        assert_eq!(bgra.len(), 16);
        assert_eq!(bgra[0], rgb[2]);
        assert_eq!(bgra[1], rgb[1]);
        assert_eq!(bgra[2], rgb[0]);
        assert_eq!(bgra[3], 255);
        assert_eq!(f.raw_yuv420p().len(), 6);
    }
}
