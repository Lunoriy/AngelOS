//! H.264 in-loop deblocking filter (luma and chroma).

use super::picture::Picture;
use super::sps::Pps;
use super::tables::{ALPHA, BETA, CHROMA_QP, TC0};

#[inline]
fn clip255(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

fn chroma_qp(pps: &Pps, plane: usize, qp: i32) -> i32 {
    let idx = (qp + pps.chroma_qp_index_offset[plane]).clamp(0, 51) as usize;
    CHROMA_QP[idx]
}

fn check_mv(ref_a: i8, mv_a: [i16; 2], ref_b: i8, mv_b: [i16; 2]) -> i32 {
    if ref_a != ref_b {
        return 1;
    }
    if ref_a != -1 {
        let dx = (mv_a[0] as i32 - mv_b[0] as i32).abs();
        let dy = (mv_a[1] as i32 - mv_b[1] as i32).abs();
        if dx >= 4 || dy >= 4 {
            return 1;
        }
    }
    0
}

#[derive(Clone, Copy)]
struct FilterParams {
    alpha: i32,
    beta: i32,
    idx_a: usize,
}

fn filter_params(qp: i32, alpha_off: i32, beta_off: i32) -> FilterParams {
    let ia = (qp + alpha_off).clamp(0, 51) as usize;
    let ib = (qp + beta_off).clamp(0, 51) as usize;
    FilterParams {
        alpha: ALPHA[ia],
        beta: BETA[ib],
        idx_a: ia,
    }
}

#[allow(clippy::too_many_arguments)]
fn luma_filter_v(
    plane: &mut [u8],
    stride: usize,
    x_edge: usize,
    y0: usize,
    b_s: &[i32; 4],
    fp: FilterParams,
    intra: bool,
) {
    if fp.alpha == 0 || fp.beta == 0 {
        return;
    }
    let alpha = fp.alpha;
    let beta = fp.beta;
    if b_s[0] < 4 || !intra {
        for seg in 0..4 {
            let tc_orig = TC0[fp.idx_a][b_s[seg].clamp(0, 3) as usize];
            if tc_orig < 0 {
                continue;
            }
            let tc_orig = tc_orig;
            for r in 0..4 {
                let row = y0 + seg * 4 + r;
                let idx = row * stride + x_edge;
                let p0 = plane[idx - 1] as i32;
                let p1 = plane[idx - 2] as i32;
                let p2 = plane[idx - 3] as i32;
                let q0 = plane[idx] as i32;
                let q1 = plane[idx + 1] as i32;
                let q2 = plane[idx + 2] as i32;
                if (p0 - q0).abs() < alpha
                    && (p1 - p0).abs() < beta
                    && (q1 - q0).abs() < beta
                {
                    let mut tc = tc_orig;
                    if (p2 - p0).abs() < beta {
                        if tc_orig != 0 {
                            let base = (p0 + q0 + 1) >> 1;
                            let nv = p1 + (((p2 + base) >> 1) - p1).clamp(-tc_orig, tc_orig);
                            plane[idx - 2] = nv.clamp(0, 255) as u8;
                        }
                        tc += 1;
                    }
                    if (q2 - q0).abs() < beta {
                        if tc_orig != 0 {
                            let base = (p0 + q0 + 1) >> 1;
                            let nv = q1 + (((q2 + base) >> 1) - q1).clamp(-tc_orig, tc_orig);
                            plane[idx + 1] = nv.clamp(0, 255) as u8;
                        }
                        tc += 1;
                    }
                    let delta = ((((q0 - p0) * 4) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
                    plane[idx - 1] = clip255(p0 + delta);
                    plane[idx] = clip255(q0 - delta);
                }
            }
        }
    } else {
        for r in 0..16 {
            let row = y0 + r;
            let idx = row * stride + x_edge;
            let p2 = plane[idx - 3] as i32;
            let p1 = plane[idx - 2] as i32;
            let p0 = plane[idx - 1] as i32;
            let q0 = plane[idx] as i32;
            let q1 = plane[idx + 1] as i32;
            let q2 = plane[idx + 2] as i32;
            if (p0 - q0).abs() < alpha
                && (p1 - p0).abs() < beta
                && (q1 - q0).abs() < beta
            {
                if (p0 - q0).abs() < ((alpha >> 2) + 2) {
                    if (p2 - p0).abs() < beta {
                        let p3 = plane[idx - 4] as i32;
                        let np0 = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
                        let np1 = (p2 + p1 + p0 + q0 + 2) >> 2;
                        let np2 = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
                        plane[idx - 1] = np0.clamp(0, 255) as u8;
                        plane[idx - 2] = np1.clamp(0, 255) as u8;
                        plane[idx - 3] = np2.clamp(0, 255) as u8;
                    } else {
                        plane[idx - 1] = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                    }
                    if (q2 - q0).abs() < beta {
                        let q3 = plane[idx + 3] as i32;
                        let nq0 = (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3;
                        let nq1 = (p0 + q0 + q1 + q2 + 2) >> 2;
                        let nq2 = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
                        plane[idx] = nq0.clamp(0, 255) as u8;
                        plane[idx + 1] = nq1.clamp(0, 255) as u8;
                        plane[idx + 2] = nq2.clamp(0, 255) as u8;
                    } else {
                        plane[idx] = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
                    }
                } else {
                    let np0 = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                    let nq0 = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
                    plane[idx - 1] = np0;
                    plane[idx] = nq0;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn luma_filter_h(
    plane: &mut [u8],
    stride: usize,
    x0: usize,
    y_edge: usize,
    b_s: &[i32; 4],
    fp: FilterParams,
    intra: bool,
) {
    if fp.alpha == 0 || fp.beta == 0 {
        return;
    }
    let alpha = fp.alpha;
    let beta = fp.beta;
    if b_s[0] < 4 || !intra {
        for seg in 0..4 {
            let tc_orig = TC0[fp.idx_a][b_s[seg].clamp(0, 3) as usize];
            if tc_orig < 0 {
                continue;
            }
            for c in 0..4 {
                let col = x0 + seg * 4 + c;
                let idx = y_edge * stride + col;
                let p0 = plane[idx - stride] as i32;
                let p1 = plane[idx - 2 * stride] as i32;
                let p2 = plane[idx - 3 * stride] as i32;
                let q0 = plane[idx] as i32;
                let q1 = plane[idx + stride] as i32;
                let q2 = plane[idx + 2 * stride] as i32;
                if (p0 - q0).abs() < alpha
                    && (p1 - p0).abs() < beta
                    && (q1 - q0).abs() < beta
                {
                    let mut tc = tc_orig;
                    if (p2 - p0).abs() < beta {
                        if tc_orig != 0 {
                            let base = (p0 + q0 + 1) >> 1;
                            let nv = p1 + (((p2 + base) >> 1) - p1).clamp(-tc_orig, tc_orig);
                            plane[idx - 2 * stride] = nv.clamp(0, 255) as u8;
                        }
                        tc += 1;
                    }
                    if (q2 - q0).abs() < beta {
                        if tc_orig != 0 {
                            let base = (p0 + q0 + 1) >> 1;
                            let nv = q1 + (((q2 + base) >> 1) - q1).clamp(-tc_orig, tc_orig);
                            plane[idx + stride] = nv.clamp(0, 255) as u8;
                        }
                        tc += 1;
                    }
                    let delta = ((((q0 - p0) * 4) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
                    plane[idx - stride] = clip255(p0 + delta);
                    plane[idx] = clip255(q0 - delta);
                }
            }
        }
    } else {
        for c in 0..16 {
            let col = x0 + c;
            let idx = y_edge * stride + col;
            let p2 = plane[idx - 3 * stride] as i32;
            let p1 = plane[idx - 2 * stride] as i32;
            let p0 = plane[idx - stride] as i32;
            let q0 = plane[idx] as i32;
            let q1 = plane[idx + stride] as i32;
            let q2 = plane[idx + 2 * stride] as i32;
            if (p0 - q0).abs() < alpha
                && (p1 - p0).abs() < beta
                && (q1 - q0).abs() < beta
            {
                if (p0 - q0).abs() < ((alpha >> 2) + 2) {
                    if (p2 - p0).abs() < beta {
                        let p3 = plane[idx - 4 * stride] as i32;
                        let np0 = (p2 + 2 * p1 + 2 * p0 + 2 * q0 + q1 + 4) >> 3;
                        let np1 = (p2 + p1 + p0 + q0 + 2) >> 2;
                        let np2 = (2 * p3 + 3 * p2 + p1 + p0 + q0 + 4) >> 3;
                        plane[idx - stride] = np0.clamp(0, 255) as u8;
                        plane[idx - 2 * stride] = np1.clamp(0, 255) as u8;
                        plane[idx - 3 * stride] = np2.clamp(0, 255) as u8;
                    } else {
                        plane[idx - stride] = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                    }
                    if (q2 - q0).abs() < beta {
                        let q3 = plane[idx + 3 * stride] as i32;
                        let nq0 = (p1 + 2 * p0 + 2 * q0 + 2 * q1 + q2 + 4) >> 3;
                        let nq1 = (p0 + q0 + q1 + q2 + 2) >> 2;
                        let nq2 = (2 * q3 + 3 * q2 + q1 + q0 + p0 + 4) >> 3;
                        plane[idx] = nq0.clamp(0, 255) as u8;
                        plane[idx + stride] = nq1.clamp(0, 255) as u8;
                        plane[idx + 2 * stride] = nq2.clamp(0, 255) as u8;
                    } else {
                        plane[idx] = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
                    }
                } else {
                    let np0 = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                    let nq0 = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
                    plane[idx - stride] = np0;
                    plane[idx] = nq0;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn chroma_filter_v(
    plane: &mut [u8],
    stride: usize,
    x_edge: usize,
    y0: usize,
    b_s: &[i32; 4],
    fp: FilterParams,
    intra: bool,
) {
    if fp.alpha == 0 || fp.beta == 0 {
        return;
    }
    let alpha = fp.alpha;
    let beta = fp.beta;
    if b_s[0] < 4 || !intra {
        for seg in 0..4 {
            let tc = TC0[fp.idx_a][b_s[seg].clamp(0, 3) as usize] + 1;
            if tc <= 0 {
                continue;
            }
            for r in 0..2 {
                let row = y0 + seg * 2 + r;
                let idx = row * stride + x_edge;
                let p0 = plane[idx - 1] as i32;
                let p1 = plane[idx - 2] as i32;
                let q0 = plane[idx] as i32;
                let q1 = plane[idx + 1] as i32;
                if (p0 - q0).abs() < alpha
                    && (p1 - p0).abs() < beta
                    && (q1 - q0).abs() < beta
                {
                    let delta = ((((q0 - p0) * 4) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
                    plane[idx - 1] = clip255(p0 + delta);
                    plane[idx] = clip255(q0 - delta);
                }
            }
        }
    } else {
        for r in 0..8 {
            let row = y0 + r;
            let idx = row * stride + x_edge;
            let p0 = plane[idx - 1] as i32;
            let p1 = plane[idx - 2] as i32;
            let q0 = plane[idx] as i32;
            let q1 = plane[idx + 1] as i32;
            if (p0 - q0).abs() < alpha
                && (p1 - p0).abs() < beta
                && (q1 - q0).abs() < beta
            {
                plane[idx - 1] = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                plane[idx] = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn chroma_filter_h(
    plane: &mut [u8],
    stride: usize,
    x0: usize,
    y_edge: usize,
    b_s: &[i32; 4],
    fp: FilterParams,
    intra: bool,
) {
    if fp.alpha == 0 || fp.beta == 0 {
        return;
    }
    let alpha = fp.alpha;
    let beta = fp.beta;
    if b_s[0] < 4 || !intra {
        for seg in 0..4 {
            let tc = TC0[fp.idx_a][b_s[seg].clamp(0, 3) as usize] + 1;
            if tc <= 0 {
                continue;
            }
            for c in 0..2 {
                let col = x0 + seg * 2 + c;
                let idx = y_edge * stride + col;
                let p0 = plane[idx - stride] as i32;
                let p1 = plane[idx - 2 * stride] as i32;
                let q0 = plane[idx] as i32;
                let q1 = plane[idx + stride] as i32;
                if (p0 - q0).abs() < alpha
                    && (p1 - p0).abs() < beta
                    && (q1 - q0).abs() < beta
                {
                    let delta = ((((q0 - p0) * 4) + (p1 - q1) + 4) >> 3).clamp(-tc, tc);
                    plane[idx - stride] = clip255(p0 + delta);
                    plane[idx] = clip255(q0 - delta);
                }
            }
        }
    } else {
        for c in 0..8 {
            let col = x0 + c;
            let idx = y_edge * stride + col;
            let p0 = plane[idx - stride] as i32;
            let p1 = plane[idx - 2 * stride] as i32;
            let q0 = plane[idx] as i32;
            let q1 = plane[idx + stride] as i32;
            if (p0 - q0).abs() < alpha
                && (p1 - p0).abs() < beta
                && (q1 - q0).abs() < beta
            {
                plane[idx - stride] = ((2 * p1 + p0 + q1 + 2) >> 2).clamp(0, 255) as u8;
                plane[idx] = ((2 * q1 + q0 + p1 + 2) >> 2).clamp(0, 255) as u8;
            }
        }
    }
}

pub fn deblock_picture(
    pic: &mut Picture,
    pps: &Pps,
    enabled: bool,
    alpha_off: i32,
    beta_off: i32,
) {
    if !enabled {
        return;
    }
    let mbw = pic.mbw;
    let mbh = pic.mbh;
    let l_stride = pic.width();
    let c_stride = pic.cw();

    for mby in 0..mbh {
        for mbx in 0..mbw {
            let mb = mby * mbw + mbx;
            let qp_cur = pic.qp[mb];
            let cur_intra = pic.mb_intra[mb];
            let slice_id = pic.mb_slice_id[mb];
            let left_avail = mbx > 0
                && pic.mb_decoded[mb - 1]
                && pic.mb_slice_id[mb - 1] == slice_id;
            let top_avail = mby > 0
                && pic.mb_decoded[mb - mbw]
                && pic.mb_slice_id[mb - mbw] == slice_id;

            // Vertical direction (MB edge + internal edges 1..3).
            for edge in 0..4usize {
                let mut b_s = [0i32; 4];
                let mut is_mb_edge = false;
                if edge == 0 {
                    if !left_avail { continue; }
                    is_mb_edge = true;
                    let nbr = mb - 1;
                    if cur_intra || pic.mb_intra[nbr] {
                        b_s = [4; 4];
                    } else {
                        for i in 0..4 {
                            let r_cur = i * 4;
                            let r_nbr = i * 4 + 3;
                            let nnz_cur = pic.nnz_luma[mb][r_cur];
                            let nnz_nbr = pic.nnz_luma[nbr][r_nbr];
                            if nnz_cur != 0 || nnz_nbr != 0 {
                                b_s[i] = 2;
                            } else {
                                b_s[i] = check_mv(
                                    pic.ref_idx[mb][r_cur],
                                    pic.mv[mb][r_cur],
                                    pic.ref_idx[nbr][r_nbr],
                                    pic.mv[nbr][r_nbr],
                                );
                            }
                        }
                    }
                    if b_s[0] + b_s[1] + b_s[2] + b_s[3] == 0 {
                        continue;
                    }
                    let qp = (qp_cur + pic.qp[nbr] + 1) >> 1;
                    let fp = filter_params(qp, alpha_off, beta_off);
                    let x_edge = mbx * 16;
                    luma_filter_v(&mut pic.y, l_stride, x_edge, mby * 16, &b_s, fp, true);
                    let qpc_cur0 = chroma_qp(pps, 0, qp_cur);
                    let qpc_nbr0 = chroma_qp(pps, 0, pic.qp[nbr]);
                    let qpc0 = (qpc_cur0 + qpc_nbr0 + 1) >> 1;
                    let fp_c0 = filter_params(qpc0, alpha_off, beta_off);
                    let cx = mbx * 8;
                    chroma_filter_v(&mut pic.u, c_stride, cx, mby * 8, &b_s, fp_c0, true);
                    let qpc_cur1 = chroma_qp(pps, 1, qp_cur);
                    let qpc_nbr1 = chroma_qp(pps, 1, pic.qp[nbr]);
                    let qpc1 = (qpc_cur1 + qpc_nbr1 + 1) >> 1;
                    let fp_c1 = filter_params(qpc1, alpha_off, beta_off);
                    chroma_filter_v(&mut pic.v, c_stride, cx, mby * 8, &b_s, fp_c1, true);
                } else {
                    if cur_intra {
                        b_s = [3; 4];
                    } else {
                        for i in 0..4 {
                            let r_left = i * 4 + (edge - 1);
                            let r_right = i * 4 + edge;
                            if pic.nnz_luma[mb][r_left] != 0 || pic.nnz_luma[mb][r_right] != 0 {
                                b_s[i] = 2;
                            } else {
                                b_s[i] = check_mv(
                                    pic.ref_idx[mb][r_left],
                                    pic.mv[mb][r_left],
                                    pic.ref_idx[mb][r_right],
                                    pic.mv[mb][r_right],
                                );
                            }
                        }
                    }
                    if b_s[0] + b_s[1] + b_s[2] + b_s[3] == 0 {
                        continue;
                    }
                    let fp = filter_params(qp_cur, alpha_off, beta_off);
                    let x_edge = mbx * 16 + edge * 4;
                    luma_filter_v(&mut pic.y, l_stride, x_edge, mby * 16, &b_s, fp, false);
                    if edge & 1 == 0 {
                        let cx = mbx * 8 + edge * 2;
                        let qpc0 = chroma_qp(pps, 0, qp_cur);
                        let fp_c0 = filter_params(qpc0, alpha_off, beta_off);
                        chroma_filter_v(&mut pic.u, c_stride, cx, mby * 8, &b_s, fp_c0, false);
                        let qpc1 = chroma_qp(pps, 1, qp_cur);
                        let fp_c1 = filter_params(qpc1, alpha_off, beta_off);
                        chroma_filter_v(&mut pic.v, c_stride, cx, mby * 8, &b_s, fp_c1, false);
                    }
                }
                let _ = is_mb_edge;
            }

            // Horizontal direction (MB edge + internal edges 1..3).
            for edge in 0..4usize {
                let mut b_s = [0i32; 4];
                if edge == 0 {
                    if !top_avail { continue; }
                    let nbr = mb - mbw;
                    if cur_intra || pic.mb_intra[nbr] {
                        b_s = [4; 4];
                    } else {
                        for i in 0..4 {
                            let r_cur = i;
                            let r_nbr = 3 * 4 + i;
                            let nnz_cur = pic.nnz_luma[mb][r_cur];
                            let nnz_nbr = pic.nnz_luma[nbr][r_nbr];
                            if nnz_cur != 0 || nnz_nbr != 0 {
                                b_s[i] = 2;
                            } else {
                                b_s[i] = check_mv(
                                    pic.ref_idx[mb][r_cur],
                                    pic.mv[mb][r_cur],
                                    pic.ref_idx[nbr][r_nbr],
                                    pic.mv[nbr][r_nbr],
                                );
                            }
                        }
                    }
                    if b_s[0] + b_s[1] + b_s[2] + b_s[3] == 0 {
                        continue;
                    }
                    let qp = (qp_cur + pic.qp[nbr] + 1) >> 1;
                    let fp = filter_params(qp, alpha_off, beta_off);
                    let y_edge = mby * 16;
                    luma_filter_h(&mut pic.y, l_stride, mbx * 16, y_edge, &b_s, fp, true);
                    let qpc_cur0 = chroma_qp(pps, 0, qp_cur);
                    let qpc_nbr0 = chroma_qp(pps, 0, pic.qp[nbr]);
                    let qpc0 = (qpc_cur0 + qpc_nbr0 + 1) >> 1;
                    let fp_c0 = filter_params(qpc0, alpha_off, beta_off);
                    let cy = mby * 8;
                    chroma_filter_h(&mut pic.u, c_stride, mbx * 8, cy, &b_s, fp_c0, true);
                    let qpc_cur1 = chroma_qp(pps, 1, qp_cur);
                    let qpc_nbr1 = chroma_qp(pps, 1, pic.qp[nbr]);
                    let qpc1 = (qpc_cur1 + qpc_nbr1 + 1) >> 1;
                    let fp_c1 = filter_params(qpc1, alpha_off, beta_off);
                    chroma_filter_h(&mut pic.v, c_stride, mbx * 8, cy, &b_s, fp_c1, true);
                } else {
                    if cur_intra {
                        b_s = [3; 4];
                    } else {
                        for i in 0..4 {
                            let r_top = (edge - 1) * 4 + i;
                            let r_bot = edge * 4 + i;
                            if pic.nnz_luma[mb][r_top] != 0 || pic.nnz_luma[mb][r_bot] != 0 {
                                b_s[i] = 2;
                            } else {
                                b_s[i] = check_mv(
                                    pic.ref_idx[mb][r_top],
                                    pic.mv[mb][r_top],
                                    pic.ref_idx[mb][r_bot],
                                    pic.mv[mb][r_bot],
                                );
                            }
                        }
                    }
                    if b_s[0] + b_s[1] + b_s[2] + b_s[3] == 0 {
                        continue;
                    }
                    let fp = filter_params(qp_cur, alpha_off, beta_off);
                    let y_edge = mby * 16 + edge * 4;
                    luma_filter_h(&mut pic.y, l_stride, mbx * 16, y_edge, &b_s, fp, false);
                    if edge & 1 == 0 {
                        let cy = mby * 8 + edge * 2;
                        let qpc0 = chroma_qp(pps, 0, qp_cur);
                        let fp_c0 = filter_params(qpc0, alpha_off, beta_off);
                        chroma_filter_h(&mut pic.u, c_stride, mbx * 8, cy, &b_s, fp_c0, false);
                        let qpc1 = chroma_qp(pps, 1, qp_cur);
                        let fp_c1 = filter_params(qpc1, alpha_off, beta_off);
                        chroma_filter_h(&mut pic.v, c_stride, mbx * 8, cy, &b_s, fp_c1, false);
                    }
                }
            }
        }
    }
}
