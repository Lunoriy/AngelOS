//! Luma quarter-pel and chroma bilinear motion compensation.

use super::picture::Picture;

#[inline]
fn clip255(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn sample_y(p: &Picture, x: i32, y: i32) -> i32 {
    let w = p.width() as i32;
    let h = p.height() as i32;
    let cx = x.clamp(0, w - 1) as usize;
    let cy = y.clamp(0, h - 1) as usize;
    p.y[cy * p.width() + cx] as i32
}

fn sample_c(p: &Picture, plane: usize, x: i32, y: i32) -> i32 {
    let cw = p.cw() as i32;
    let ch = p.ch() as i32;
    let cx = x.clamp(0, cw - 1) as usize;
    let cy = y.clamp(0, ch - 1) as usize;
    let buf = if plane == 0 { &p.u } else { &p.v };
    buf[cy * p.cw() + cx] as i32
}

fn h_raw(p: &Picture, x: i32, y: i32) -> i32 {
    (sample_y(p, x, y) + sample_y(p, x + 1, y)) * 20
        - (sample_y(p, x - 1, y) + sample_y(p, x + 2, y)) * 5
        + (sample_y(p, x - 2, y) + sample_y(p, x + 3, y))
}

fn half_h(p: &Picture, x: i32, y: i32) -> i32 {
    clip255((h_raw(p, x, y) + 16) >> 5) as i32
}

fn v_raw(p: &Picture, x: i32, y: i32) -> i32 {
    (sample_y(p, x, y) + sample_y(p, x, y + 1)) * 20
        - (sample_y(p, x, y - 1) + sample_y(p, x, y + 2)) * 5
        + (sample_y(p, x, y - 2) + sample_y(p, x, y + 3))
}

fn half_v(p: &Picture, x: i32, y: i32) -> i32 {
    clip255((v_raw(p, x, y) + 16) >> 5) as i32
}

fn half_hv(p: &Picture, x: i32, y: i32) -> i32 {
    let mut tmp = [0i32; 6];
    for k in 0..6 {
        tmp[k] = h_raw(p, x, y - 2 + k as i32);
    }
    let sum = (tmp[2] + tmp[3]) * 20 - (tmp[1] + tmp[4]) * 5 + tmp[0] + tmp[5];
    clip255((sum + 512) >> 10) as i32
}

#[inline]
fn avg(a: i32, b: i32) -> i32 {
    (a + b + 1) >> 1
}

fn interp_luma(p: &Picture, ix: i32, iy: i32, fx: u32, fy: u32) -> u8 {
    let v = match (fx, fy) {
        (0, 0) => sample_y(p, ix, iy),
        (1, 0) => avg(sample_y(p, ix, iy), half_h(p, ix, iy)),
        (2, 0) => half_h(p, ix, iy),
        (3, 0) => avg(sample_y(p, ix + 1, iy), half_h(p, ix, iy)),
        (0, 1) => avg(sample_y(p, ix, iy), half_v(p, ix, iy)),
        (0, 2) => half_v(p, ix, iy),
        (0, 3) => avg(sample_y(p, ix, iy + 1), half_v(p, ix, iy)),
        (1, 1) => avg(half_h(p, ix, iy), half_v(p, ix, iy)),
        (3, 1) => avg(half_h(p, ix, iy), half_v(p, ix + 1, iy)),
        (1, 2) => avg(half_v(p, ix, iy), half_hv(p, ix, iy)),
        (3, 2) => avg(half_v(p, ix + 1, iy), half_hv(p, ix, iy)),
        (2, 1) => avg(half_h(p, ix, iy), half_hv(p, ix, iy)),
        (2, 3) => avg(half_h(p, ix, iy + 1), half_hv(p, ix, iy)),
        (1, 3) => avg(half_h(p, ix, iy + 1), half_v(p, ix, iy)),
        (3, 3) => avg(half_h(p, ix, iy + 1), half_v(p, ix + 1, iy)),
        (2, 2) => half_hv(p, ix, iy),
        _ => 0,
    };
    clip255(v)
}

/// Motion compensate a 4x4 luma block at (px,py) in the current picture.
pub fn mc_luma_4x4(pic: &mut Picture, px: usize, py: usize, refp: &Picture, mvx: i32, mvy: i32) {
    let stride = pic.width();
    for dy in 0..4 {
        for dx in 0..4 {
            let fx = ((px + dx) as i32) * 4 + mvx;
            let fy = ((py + dy) as i32) * 4 + mvy;
            let ix = fx >> 2;
            let iy = fy >> 2;
            let v = interp_luma(refp, ix, iy, (fx & 3) as u32, (fy & 3) as u32);
            pic.y[(py + dy) * stride + px + dx] = v;
        }
    }
}

/// Motion compensate a chroma rectangle (2x2 per 4x4 luma block, possibly larger).
pub fn mc_chroma_block(
    pic: &mut Picture,
    plane: usize,
    cx: usize,
    cy: usize,
    w: usize,
    h: usize,
    refp: &Picture,
    mvx: i32,
    mvy: i32,
) {
    let cw = pic.cw();
    for dy in 0..h {
        for dx in 0..w {
            let fx = ((cx + dx) as i32) * 8 + mvx;
            let fy = ((cy + dy) as i32) * 8 + mvy;
            let ix = fx >> 3;
            let iy = fy >> 3;
            let xf = (fx & 7) as i32;
            let yf = (fy & 7) as i32;
            let s00 = sample_c(refp, plane, ix, iy);
            let s10 = sample_c(refp, plane, ix + 1, iy);
            let s01 = sample_c(refp, plane, ix, iy + 1);
            let s11 = sample_c(refp, plane, ix + 1, iy + 1);
            let a = (8 - xf) * (8 - yf);
            let b = xf * (8 - yf);
            let c = (8 - xf) * yf;
            let d = xf * yf;
            let v = (a * s00 + b * s10 + c * s01 + d * s11 + 32) >> 6;
            let out = clip255(v);
            if plane == 0 {
                pic.u[(cy + dy) * cw + cx + dx] = out;
            } else {
                pic.v[(cy + dy) * cw + cx + dx] = out;
            }
        }
    }
}
