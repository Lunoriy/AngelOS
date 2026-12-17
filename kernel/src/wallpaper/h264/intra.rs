//! Intra prediction (4x4, 16x16, 8x8 chroma) matching H.264/FFmpeg.

use super::picture::Picture;

#[inline]
fn clip255(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn n_from_coord(bx: usize, by: usize) -> usize {
    let i8x8 = (bx / 2) + 2 * (by / 2);
    let local = (bx & 1) + 2 * (by & 1);
    4 * i8x8 + local
}

fn luma_sample(
    pic: &Picture,
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    cur_n: usize,
    x: i32,
    y: i32,
    constrained: bool,
) -> Option<u8> {
    if x < 0 || y < 0 {
        return None;
    }
    let x = x as usize;
    let y = y as usize;
    let w = pic.width();
    let h = pic.height();
    if x >= w || y >= h {
        return None;
    }
    let sx = x / 16;
    let sy = y / 16;
    if sx == cur_mbx && sy == cur_mby {
        let bx = (x % 16) / 4;
        let by = (y % 16) / 4;
        if n_from_coord(bx, by) < cur_n {
            Some(pic.y[y * w + x])
        } else {
            None
        }
    } else {
        let idx = sy * pic.mbw + sx;
        if !pic.mb_decoded[idx] || pic.mb_slice_id[idx] != slice_id {
            None
        } else if constrained && !pic.mb_intra[idx] {
            None
        } else {
            Some(pic.y[y * w + x])
        }
    }
}

fn chroma_sample(
    plane: &[u8],
    cw: usize,
    ch: usize,
    mbw: usize,
    pic: &Picture,
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    x: i32,
    y: i32,
    constrained: bool,
) -> Option<u8> {
    if x < 0 || y < 0 {
        return None;
    }
    let x = x as usize;
    let y = y as usize;
    if x >= cw || y >= ch {
        return None;
    }
    let sx = x / 8;
    let sy = y / 8;
    if sx == cur_mbx && sy == cur_mby {
        return Some(plane[y * cw + x]);
    }
    let idx = sy * mbw + sx;
    if !pic.mb_decoded[idx] || pic.mb_slice_id[idx] != slice_id {
        None
    } else if constrained && !pic.mb_intra[idx] {
        None
    } else {
        Some(plane[y * cw + x])
    }
}

pub fn predict_intra4x4(
    pic: &mut Picture,
    mbx: usize,
    mby: usize,
    slice_id: u32,
    n: usize,
    mode: u8,
    top_mb_avail: bool,
    left_mb_avail: bool,
    constrained: bool,
) {
    let i8x8 = n >> 2;
    let i4 = n & 3;
    let bx = (i4 & 1) + 2 * (i8x8 & 1);
    let by = (i4 >> 1) + 2 * (i8x8 >> 1);
    let px0 = mbx * 16 + bx * 4;
    let py0 = mby * 16 + by * 4;

    let has_top = by > 0 || top_mb_avail;
    let has_left = bx > 0 || left_mb_avail;

    let mut top = [128u8; 4];
    let mut left = [128u8; 4];
    let mut tr = [128u8; 4];
    let mut lt = 128u8;

    for i in 0..4 {
        if has_top {
            top[i] = luma_sample(
                pic, mbx, mby, slice_id, n,
                px0 as i32 + i as i32, py0 as i32 - 1, constrained,
            )
            .unwrap_or(128);
        }
        if has_left {
            left[i] = luma_sample(
                pic, mbx, mby, slice_id, n,
                px0 as i32 - 1, py0 as i32 + i as i32, constrained,
            )
            .unwrap_or(128);
        }
    }
    // top-left sample
    if has_top && has_left {
        if let Some(v) = luma_sample(
            pic, mbx, mby, slice_id, n,
            px0 as i32 - 1, py0 as i32 - 1, constrained,
        ) {
            lt = v;
        }
    }
    // top-right samples: all four must be valid; otherwise replicate top[3].
    let mut tr_ok = has_top;
    if tr_ok {
        for i in 0..4 {
            match luma_sample(
                pic, mbx, mby, slice_id, n,
                px0 as i32 + 4 + i as i32, py0 as i32 - 1, constrained,
            ) {
                Some(v) => tr[i] = v,
                None => {
                    tr_ok = false;
                    break;
                }
            }
        }
    }
    if !tr_ok {
        tr = [top[3]; 4];
    }

    let mut out = [[0u8; 4]; 4];
    match mode {
        0 => {
            for y in 0..4 {
                out[y] = top;
            }
        }
        1 => {
            for y in 0..4 {
                out[y] = [left[y]; 4];
            }
        }
        2 => {
            let dc = if has_top && has_left {
                let mut s = 0i32;
                for i in 0..4 { s += top[i] as i32 + left[i] as i32; }
                ((s + 4) >> 3) as u8
            } else if has_left {
                let s: i32 = left.iter().map(|&v| v as i32).sum();
                ((s + 2) >> 2) as u8
            } else if has_top {
                let s: i32 = top.iter().map(|&v| v as i32).sum();
                ((s + 2) >> 2) as u8
            } else {
                128
            };
            for y in 0..4 {
                out[y] = [dc; 4];
            }
        }
        3 => {
            // diagonal down-left
            let t = [top[0], top[1], top[2], top[3], tr[0], tr[1], tr[2], tr[3]];
            out[0][0] = ((t[0] as i32 + 2 * t[1] as i32 + t[2] as i32 + 2) >> 2) as u8;
            let v = ((t[1] as i32 + 2 * t[2] as i32 + t[3] as i32 + 2) >> 2) as u8;
            out[1][0] = v; out[0][1] = v;
            let v = ((t[2] as i32 + 2 * t[3] as i32 + t[4] as i32 + 2) >> 2) as u8;
            out[2][0] = v; out[1][1] = v; out[0][2] = v;
            let v = ((t[3] as i32 + 2 * t[4] as i32 + t[5] as i32 + 2) >> 2) as u8;
            out[3][0] = v; out[2][1] = v; out[1][2] = v; out[0][3] = v;
            let v = ((t[4] as i32 + 2 * t[5] as i32 + t[6] as i32 + 2) >> 2) as u8;
            out[3][1] = v; out[2][2] = v; out[1][3] = v;
            let v = ((t[5] as i32 + 2 * t[6] as i32 + t[7] as i32 + 2) >> 2) as u8;
            out[3][2] = v; out[2][3] = v;
            out[3][3] = ((t[6] as i32 + 3 * t[7] as i32 + 2) >> 2) as u8;
        }
        4 => {
            // diagonal down-right
            let l = left;
            out[3][0] = ((l[3] as i32 + 2 * l[2] as i32 + l[1] as i32 + 2) >> 2) as u8;
            let v = ((l[2] as i32 + 2 * l[1] as i32 + l[0] as i32 + 2) >> 2) as u8;
            out[2][0] = v; out[3][1] = v;
            let v = ((l[1] as i32 + 2 * l[0] as i32 + lt as i32 + 2) >> 2) as u8;
            out[1][0] = v; out[2][1] = v; out[3][2] = v;
            let v = ((l[0] as i32 + 2 * lt as i32 + top[0] as i32 + 2) >> 2) as u8;
            out[0][0] = v; out[1][1] = v; out[2][2] = v; out[3][3] = v;
            let v = ((lt as i32 + 2 * top[0] as i32 + top[1] as i32 + 2) >> 2) as u8;
            out[0][1] = v; out[1][2] = v; out[2][3] = v;
            let v = ((top[0] as i32 + 2 * top[1] as i32 + top[2] as i32 + 2) >> 2) as u8;
            out[0][2] = v; out[1][3] = v;
            out[0][3] = ((top[1] as i32 + 2 * top[2] as i32 + top[3] as i32 + 2) >> 2) as u8;
        }
        5 => {
            // vertical-right
            let v = ((lt as i32 + top[0] as i32 + 1) >> 1) as u8;
            out[0][0] = v; out[2][1] = v;
            let v = ((top[0] as i32 + top[1] as i32 + 1) >> 1) as u8;
            out[0][1] = v; out[2][2] = v;
            let v = ((top[1] as i32 + top[2] as i32 + 1) >> 1) as u8;
            out[0][2] = v; out[2][3] = v;
            out[0][3] = ((top[2] as i32 + top[3] as i32 + 1) >> 1) as u8;
            let v = ((left[0] as i32 + 2 * lt as i32 + top[0] as i32 + 2) >> 2) as u8;
            out[1][0] = v; out[3][1] = v;
            let v = ((lt as i32 + 2 * top[0] as i32 + top[1] as i32 + 2) >> 2) as u8;
            out[1][1] = v; out[3][2] = v;
            let v = ((top[0] as i32 + 2 * top[1] as i32 + top[2] as i32 + 2) >> 2) as u8;
            out[1][2] = v; out[3][3] = v;
            out[1][3] = ((top[1] as i32 + 2 * top[2] as i32 + top[3] as i32 + 2) >> 2) as u8;
            out[2][0] = ((lt as i32 + 2 * left[0] as i32 + left[1] as i32 + 2) >> 2) as u8;
            out[3][0] = ((left[0] as i32 + 2 * left[1] as i32 + left[2] as i32 + 2) >> 2) as u8;
        }
        6 => {
            // horizontal-down
            let v = ((lt as i32 + left[0] as i32 + 1) >> 1) as u8;
            out[0][0] = v; out[1][2] = v;
            let v = ((left[0] as i32 + 2 * lt as i32 + top[0] as i32 + 2) >> 2) as u8;
            out[0][1] = v; out[1][3] = v;
            out[0][2] = ((lt as i32 + 2 * top[0] as i32 + top[1] as i32 + 2) >> 2) as u8;
            out[0][3] = ((top[0] as i32 + 2 * top[1] as i32 + top[2] as i32 + 2) >> 2) as u8;
            let v = ((left[0] as i32 + left[1] as i32 + 1) >> 1) as u8;
            out[1][0] = v; out[2][2] = v;
            let v = ((lt as i32 + 2 * left[0] as i32 + left[1] as i32 + 2) >> 2) as u8;
            out[1][1] = v; out[2][3] = v;
            let v = ((left[1] as i32 + left[2] as i32 + 1) >> 1) as u8;
            out[2][0] = v; out[3][2] = v;
            let v = ((left[0] as i32 + 2 * left[1] as i32 + left[2] as i32 + 2) >> 2) as u8;
            out[2][1] = v; out[3][3] = v;
            out[3][0] = ((left[2] as i32 + left[3] as i32 + 1) >> 1) as u8;
            out[3][1] = ((left[1] as i32 + 2 * left[2] as i32 + left[3] as i32 + 2) >> 2) as u8;
        }
        7 => {
            // vertical-left
            let t = [top[0], top[1], top[2], top[3], tr[0], tr[1], tr[2], tr[3]];
            out[0][0] = ((t[0] as i32 + t[1] as i32 + 1) >> 1) as u8;
            let v = ((t[1] as i32 + t[2] as i32 + 1) >> 1) as u8;
            out[0][1] = v; out[2][0] = v;
            let v = ((t[2] as i32 + t[3] as i32 + 1) >> 1) as u8;
            out[0][2] = v; out[2][1] = v;
            let v = ((t[3] as i32 + t[4] as i32 + 1) >> 1) as u8;
            out[0][3] = v; out[2][2] = v;
            out[2][3] = ((t[4] as i32 + t[5] as i32 + 1) >> 1) as u8;
            out[1][0] = ((t[0] as i32 + 2 * t[1] as i32 + t[2] as i32 + 2) >> 2) as u8;
            let v = ((t[1] as i32 + 2 * t[2] as i32 + t[3] as i32 + 2) >> 2) as u8;
            out[1][1] = v; out[3][0] = v;
            let v = ((t[2] as i32 + 2 * t[3] as i32 + t[4] as i32 + 2) >> 2) as u8;
            out[1][2] = v; out[3][1] = v;
            let v = ((t[3] as i32 + 2 * t[4] as i32 + t[5] as i32 + 2) >> 2) as u8;
            out[1][3] = v; out[3][2] = v;
            out[3][3] = ((t[4] as i32 + 2 * t[5] as i32 + t[6] as i32 + 2) >> 2) as u8;
        }
        _ => {
            // mode 8 horizontal-up
            let l = left;
            out[0][0] = ((l[0] as i32 + l[1] as i32 + 1) >> 1) as u8;
            out[0][1] = ((l[0] as i32 + 2 * l[1] as i32 + l[2] as i32 + 2) >> 2) as u8;
            let v = ((l[1] as i32 + l[2] as i32 + 1) >> 1) as u8;
            out[0][2] = v; out[1][0] = v;
            let v = ((l[1] as i32 + 2 * l[2] as i32 + l[3] as i32 + 2) >> 2) as u8;
            out[0][3] = v; out[1][1] = v;
            let v = ((l[2] as i32 + l[3] as i32 + 1) >> 1) as u8;
            out[1][2] = v; out[2][0] = v;
            let v = ((l[2] as i32 + 3 * l[3] as i32 + 2) >> 2) as u8;
            out[1][3] = v; out[2][1] = v;
            out[2][3] = l[3];
            out[3][1] = l[3];
            out[3][0] = l[3];
            out[2][2] = l[3];
            out[3][2] = l[3];
            out[3][3] = l[3];
        }
    }

    let w = pic.width();
    for y in 0..4 {
        for x in 0..4 {
            pic.y[(py0 + y) * w + px0 + x] = out[y][x];
        }
    }
}

pub fn predict_intra16x16(
    pic: &mut Picture,
    mbx: usize,
    mby: usize,
    slice_id: u32,
    mode: u8,
    top_avail: bool,
    left_avail: bool,
    constrained: bool,
) {
    let px0 = mbx * 16;
    let py0 = mby * 16;
    let mut top = [128u8; 16];
    let mut left = [128u8; 16];
    for i in 0..16 {
        if top_avail {
            top[i] = luma_sample(
                pic, mbx, mby, slice_id, 0,
                (px0 + i) as i32, py0 as i32 - 1, constrained,
            )
            .unwrap_or(128);
        }
        if left_avail {
            left[i] = luma_sample(
                pic, mbx, mby, slice_id, 0,
                px0 as i32 - 1, (py0 + i) as i32, constrained,
            )
            .unwrap_or(128);
        }
    }
    let mut lt = 128u8;
    if top_avail && left_avail {
        if let Some(v) = luma_sample(
            pic, mbx, mby, slice_id, 0,
            px0 as i32 - 1, py0 as i32 - 1, constrained,
        ) {
            lt = v;
        } else {
            lt = top[0];
        }
    }
    let mut out = [[128u8; 16]; 16];
    // Pred mode numbering follows FFmpeg/H.264 chroma: 0=DC, 1=horizontal,
    // 2=vertical, 3=plane.
    match mode {
        0 => {
            let dc = if top_avail && left_avail {
                let s: i32 = top.iter().map(|&v| v as i32).sum::<i32>()
                    + left.iter().map(|&v| v as i32).sum::<i32>();
                ((s + 16) >> 5) as u8
            } else if left_avail {
                let s: i32 = left.iter().map(|&v| v as i32).sum();
                ((s + 8) >> 4) as u8
            } else if top_avail {
                let s: i32 = top.iter().map(|&v| v as i32).sum();
                ((s + 8) >> 4) as u8
            } else {
                128
            };
            for y in 0..16 { out[y] = [dc; 16]; }
        }
        1 => {
            for y in 0..16 { out[y] = [left[y]; 16]; }
        }
        2 => {
            for y in 0..16 { out[y] = top; }
        }
        _ => {
            // plane
            let mut h = top[8] as i32 - top[6] as i32;
            for k in 2..=8i32 {
                let hi = top[(7 + k) as usize] as i32;
                let lo = if k == 8 { lt as i32 } else { top[(7 - k) as usize] as i32 };
                h += k * (hi - lo);
            }
            let mut v = left[8] as i32 - left[6] as i32;
            for k in 2..=8i32 {
                let hi = left[(7 + k) as usize] as i32;
                let lo = if k == 8 { lt as i32 } else { left[(7 - k) as usize] as i32 };
                v += k * (hi - lo);
            }
            h = (5 * h + 32) >> 6;
            v = (5 * v + 32) >> 6;
            let mut a = 16 * (left[15] as i32 + top[15] as i32 + 1) - 7 * (v + h);
            for y in 0..16 {
                let mut b = a;
                for x in 0..16 {
                    out[y][x] = clip255((b) >> 5);
                    b += h;
                }
                a += v;
            }
        }
    }
    let w = pic.width();
    for y in 0..16 {
        for x in 0..16 {
            pic.y[(py0 + y) * w + px0 + x] = out[y][x];
        }
    }
}

pub fn predict_chroma(
    pic: &mut Picture,
    mbx: usize,
    mby: usize,
    slice_id: u32,
    mode: u8,
    top_avail: bool,
    left_avail: bool,
    constrained: bool,
    plane: usize, // 0 = U/Cb, 1 = V/Cr
) {
    let cw = pic.cw();
    let ch = pic.ch();
    let px0 = mbx * 8;
    let py0 = mby * 8;
    let mut top = [128u8; 8];
    let mut left = [128u8; 8];
    let mut lt = 128u8;
    {
        let plane_ref: &[u8] = if plane == 0 { &pic.u } else { &pic.v };
        for i in 0..8 {
            if top_avail {
                top[i] = chroma_sample(
                    plane_ref, cw, ch, pic.mbw, pic, mbx, mby, slice_id,
                    (px0 + i) as i32, py0 as i32 - 1, constrained,
                )
                .unwrap_or(128);
            }
            if left_avail {
                left[i] = chroma_sample(
                    plane_ref, cw, ch, pic.mbw, pic, mbx, mby, slice_id,
                    px0 as i32 - 1, (py0 + i) as i32, constrained,
                )
                .unwrap_or(128);
            }
        }
        if top_avail && left_avail {
            if let Some(v) = chroma_sample(
                plane_ref, cw, ch, pic.mbw, pic, mbx, mby, slice_id,
                px0 as i32 - 1, py0 as i32 - 1, constrained,
            ) {
                lt = v;
            } else {
                lt = top[0];
            }
        }
    }
    let mut out = [[128u8; 8]; 8];
    let plane_ref_mut: &mut [u8] = if plane == 0 { &mut pic.u } else { &mut pic.v };
    match mode {
        0 => {
            // DC
            if top_avail && left_avail {
                let mut dc_top_l = 0i32;
                let mut dc_top_r = 0i32;
                let mut dc_left_t = 0i32;
                let mut dc_left_b = 0i32;
                for i in 0..4 {
                    dc_top_l += top[i] as i32;
                    dc_top_r += top[4 + i] as i32;
                    dc_left_t += left[i] as i32;
                    dc_left_b += left[4 + i] as i32;
                }
                let dc0 = ((dc_left_t + dc_top_l + 4) >> 3) as u8;
                let dc1 = ((dc_top_r + 2) >> 2) as u8;
                let dc2 = ((dc_left_b + 2) >> 2) as u8;
                let dc3 = ((dc_top_r + dc_left_b + 4) >> 3) as u8;
                for y in 0..4 {
                    for x in 0..4 { out[y][x] = dc0; }
                    for x in 4..8 { out[y][x] = dc1; }
                }
                for y in 4..8 {
                    for x in 0..4 { out[y][x] = dc2; }
                    for x in 4..8 { out[y][x] = dc3; }
                }
            } else if top_avail {
                let s0: i32 = top[0..4].iter().map(|&v| v as i32).sum();
                let s1: i32 = top[4..8].iter().map(|&v| v as i32).sum();
                let d0 = ((s0 + 2) >> 2) as u8;
                let d1 = ((s1 + 2) >> 2) as u8;
                for y in 0..8 {
                    for x in 0..4 { out[y][x] = d0; }
                    for x in 4..8 { out[y][x] = d1; }
                }
            } else if left_avail {
                let s0: i32 = left[0..4].iter().map(|&v| v as i32).sum();
                let s1: i32 = left[4..8].iter().map(|&v| v as i32).sum();
                let d0 = ((s0 + 2) >> 2) as u8;
                let d1 = ((s1 + 2) >> 2) as u8;
                for y in 0..4 {
                    for x in 0..8 { out[y][x] = d0; }
                }
                for y in 4..8 {
                    for x in 0..8 { out[y][x] = d1; }
                }
            } else {
                for y in 0..8 { for x in 0..8 { out[y][x] = 128; } }
            }
        }
        1 => {
            // horizontal
            for y in 0..8 {
                for x in 0..8 { out[y][x] = left[y]; }
            }
        }
        2 => {
            // vertical
            for y in 0..8 {
                for x in 0..8 { out[y][x] = top[x]; }
            }
        }
        _ => {
            // plane
            let mut h = top[4] as i32 - top[2] as i32;
            for k in 2..=4i32 {
                let hi = top[(3 + k) as usize] as i32;
                let lo = if k == 4 { lt as i32 } else { top[(3 - k) as usize] as i32 };
                h += k * (hi - lo);
            }
            let mut v = left[4] as i32 - left[2] as i32;
            for k in 2..=4i32 {
                let hi = left[(3 + k) as usize] as i32;
                let lo = if k == 4 { lt as i32 } else { left[(3 - k) as usize] as i32 };
                v += k * (hi - lo);
            }
            h = (17 * h + 16) >> 5;
            v = (17 * v + 16) >> 5;
            let mut a = 16 * (left[7] as i32 + top[7] as i32 + 1) - 3 * (v + h);
            for y in 0..8 {
                let mut b = a;
                for x in 0..8 {
                    out[y][x] = clip255(b >> 5);
                    b += h;
                }
                a += v;
            }
        }
    }
    for y in 0..8 {
        for x in 0..8 {
            plane_ref_mut[(py0 + y) * cw + px0 + x] = out[y][x];
        }
    }
}
