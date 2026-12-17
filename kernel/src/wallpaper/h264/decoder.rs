//! H.264 baseline slice decoder (CAVLC, I/P slices, 4:2:0 8-bit).

use alloc::vec;
use alloc::vec::Vec;

use super::bitreader::{rbsp_from_ebsp, BitReader};
use super::cavlc::decode_residual;
use super::deblock::deblock_picture;
use super::intra::{predict_chroma, predict_intra16x16, predict_intra4x4};
use super::motion::{mc_chroma_block, mc_luma_4x4};
use super::picture::Picture;
use super::sps::{parse_pps, parse_sps, Pps, Sps};
use super::tables::{
    CHROMA_QP, DEQUANT4_INIT, GOLOMB_TO_INTER_CBP, GOLOMB_TO_INTRA4X4_CBP, I16_MB_INFO, ZIGZAG,
};
use super::yuv::YuvFrame;
use super::mp4::split_avcc;
use super::Result;

const PART_NOT_AVAILABLE: i8 = -2;
const LIST_NOT_USED: i8 = -1;

#[derive(Clone)]
struct RefPic {
    pic: Picture,
    frame_num: u32,
    long_term: bool,
    long_term_idx: u32,
}

#[derive(Clone, Copy)]
struct Mmco {
    op: u32,
    a: u32,
}

pub struct Decoder {
    sps: Vec<Option<Sps>>,
    pps: Vec<Option<Pps>>,
    refs: Vec<RefPic>,
    next_slice_id: u32,
}

impl Decoder {
    pub fn new() -> Self {
        Self {
            sps: vec![None; 32],
            pps: vec![None; 256],
            refs: Vec::new(),
            next_slice_id: 1,
        }
    }

    pub fn push_parameter_sets(&mut self, sps: &[Vec<u8>], pps: &[Vec<u8>]) -> Result<()> {
        let mut sink = Vec::new();
        for s in sps {
            // Parameter sets may be given with or without a NAL header byte.
            if !s.is_empty() && (s[0] & 0x1f) == 7 {
                self.decode_nal(s, &mut sink)?;
            } else {
                let mut n = Vec::with_capacity(s.len() + 1);
                n.push(0x67);
                n.extend_from_slice(s);
                self.decode_nal(&n, &mut sink)?;
            }
        }
        for p in pps {
            if !p.is_empty() && (p[0] & 0x1f) == 8 {
                self.decode_nal(p, &mut sink)?;
            } else {
                let mut n = Vec::with_capacity(p.len() + 1);
                n.push(0x68);
                n.extend_from_slice(p);
                self.decode_nal(&n, &mut sink)?;
            }
        }
        Ok(())
    }

    pub fn decode_avcc(
        &mut self,
        sample: &[u8],
        length_size: u8,
        out: &mut Vec<YuvFrame>,
    ) -> Result<usize> {
        let nals = split_avcc(sample, length_size)?;
        let mut frames = 0usize;
        for nal in nals {
            let before = out.len();
            self.decode_nal(nal, out)?;
            if out.len() > before {
                frames += 1;
            }
        }
        Ok(frames)
    }

    pub fn decode_nal(&mut self, nal: &[u8], out: &mut Vec<YuvFrame>) -> Result<()> {
        if nal.is_empty() {
            return Err("empty NAL");
        }
        let nal_ref_idc = ((nal[0] >> 5) & 3) as u32;
        let nal_type = (nal[0] & 0x1f) as u32;
        match nal_type {
            7 => {
                let rbsp = rbsp_from_ebsp(&nal[1..]);
                let sps = parse_sps(&rbsp)?;
                let id = sps.id as usize;
                self.sps[id] = Some(sps);
                Ok(())
            }
            8 => {
                let rbsp = rbsp_from_ebsp(&nal[1..]);
                let mut peek = BitReader::new(&rbsp);
                let _id = peek.get_ue()?;
                let sps_id = peek.get_ue()? as usize;
                if sps_id >= self.sps.len() {
                    return Err("PPS references missing SPS");
                }
                let sps = self.sps[sps_id].as_ref().ok_or("PPS references missing SPS")?;
                let pps = parse_pps(&rbsp, sps)?;
                let id = pps.id as usize;
                self.pps[id] = Some(pps);
                Ok(())
            }
            1 | 5 => {
                let rbsp = rbsp_from_ebsp(&nal[1..]);
                self.decode_slice(&rbsp, nal_ref_idc, nal_type, out)
            }
            6 | 9 | 12 => Ok(()),
            _ => Err("unsupported NAL unit type"),
        }
    }

    fn decode_slice(
        &mut self,
        rbsp: &[u8],
        nal_ref_idc: u32,
        nal_type: u32,
        out: &mut Vec<YuvFrame>,
    ) -> Result<()> {
        let mut r = BitReader::new(rbsp);
        let first_mb = r.get_ue()?;
        if first_mb != 0 {
            return Err("multi-slice pictures unsupported");
        }
        let slice_type_raw = r.get_ue()?;
        let slice_type = match slice_type_raw % 5 {
            0 => 0u8, // P
            2 => 2u8, // I
            1 => return Err("B slices unsupported"),
            3 => return Err("SP slices unsupported"),
            4 => return Err("SI slices unsupported"),
            _ => return Err("invalid slice type"),
        };
        let pps_id = r.get_ue()? as usize;
        if pps_id >= self.pps.len() {
            return Err("invalid PPS id");
        }
        let pps = self.pps[pps_id].clone().ok_or("missing PPS")?;
        if pps.sps_id as usize >= self.sps.len() {
            return Err("invalid SPS id");
        }
        let sps = self.sps[pps.sps_id as usize].clone().ok_or("missing SPS")?;

        let frame_num = if sps.log2_max_frame_num == 0 {
            0
        } else {
            r.read_bits(sps.log2_max_frame_num)
        };
        if sps.max_frame_num != 0 && frame_num >= sps.max_frame_num {
            return Err("frame_num out of range");
        }
        if !sps.frame_mbs_only_flag {
            return Err("interlaced H.264 unsupported");
        }
        let idr = nal_type == 5;
        if idr {
            let _idr_pic_id = r.get_ue()?;
        }
        let mut poc_lsb = 0u32;
        match sps.pic_order_cnt_type {
            0 => {
                poc_lsb = r.read_bits(sps.log2_max_pic_order_cnt_lsb);
                if pps.pic_order_present {
                    let _delta_poc_bottom = r.get_se()?;
                }
            }
            1 => {
                if !sps.delta_pic_order_always_zero_flag {
                    let _delta_pic_order_cnt0 = r.get_se()?;
                }
                if pps.pic_order_present {
                    let _delta_pic_order_cnt1 = r.get_se()?;
                }
            }
            _ => {}
        }
        if pps.redundant_pic_cnt_present {
            let _redundant_pic_cnt = r.get_ue()?;
        }
        let mut ref_count_l0 = 0u32;
        if slice_type != 2 {
            ref_count_l0 = pps.num_ref_idx_l0_default_minus1 + 1;
            let override_flag = r.read_bit();
            if r.overrun() {
                return Err("slice header overrun");
            }
            if override_flag != 0 {
                ref_count_l0 = r.get_ue()? + 1;
            }
            if ref_count_l0 == 0 || ref_count_l0 > 16 {
                return Err("invalid reference count");
            }
        }
        // Reference picture list modification.
        let mut reorder_ops: Vec<(u32, u32)> = Vec::new();
        if slice_type != 2 {
            let flag = r.read_bit();
            if r.overrun() {
                return Err("slice header overrun");
            }
            if flag != 0 {
                loop {
                    let idc = r.get_ue()?;
                    if idc == 3 {
                        break;
                    }
                    match idc {
                        0 | 1 => {
                            let val = r.get_ue()?;
                            reorder_ops.push((idc, val));
                        }
                        2 => {
                            let _long_term_pic_num = r.get_ue()?;
                            return Err("long-term reference reordering unsupported");
                        }
                        _ => return Err("invalid ref_pic_list_modification"),
                    }
                    if reorder_ops.len() > 64 {
                        return Err("too many reference reorder operations");
                    }
                }
            }
        }
        // Decoded reference picture marking syntax.
        let mut mmcos: Vec<Mmco> = Vec::new();
        let mut idr_long_term = false;
        let mut idr_long_term_idx = 0u32;
        if nal_ref_idc != 0 {
            if idr {
                let _no_output_of_prior_pics = r.read_bit();
                let long_term_flag = r.read_bit();
                if r.overrun() {
                    return Err("slice header overrun");
                }
                if long_term_flag != 0 {
                    idr_long_term = true;
                    idr_long_term_idx = 0;
                }
            } else {
                let adaptive = r.read_bit();
                if r.overrun() {
                    return Err("slice header overrun");
                }
                if adaptive != 0 {
                    loop {
                        let op = r.get_ue()?;
                        if op == 0 {
                            break;
                        }
                        match op {
                            1 => {
                                let diff = r.get_ue()?;
                                mmcos.push(Mmco { op, a: diff });
                            }
                            2 => {
                                let _long_term_pic_num = r.get_ue()?;
                                return Err("long-term reference marking unsupported");
                            }
                            3 => {
                                let _diff = r.get_ue()?;
                                let _idx = r.get_ue()?;
                                return Err("long-term reference marking unsupported");
                            }
                            4 => {
                                let _idx = r.get_ue()?;
                                return Err("long-term reference marking unsupported");
                            }
                            5 => {
                                mmcos.push(Mmco { op, a: 0 });
                            }
                            6 => {
                                let _idx = r.get_ue()?;
                                return Err("long-term reference marking unsupported");
                            }
                            _ => return Err("invalid memory management control operation"),
                        }
                        if mmcos.len() > 64 {
                            return Err("too many MMCO operations");
                        }
                    }
                }
            }
        }
        let slice_qp_delta = r.get_se()?;
        let slice_qp = pps.pic_init_qp + slice_qp_delta;
        if slice_qp < 0 || slice_qp > 51 {
            return Err("slice QP out of range");
        }
        let mut deblock_enabled = true;
        let mut alpha_off = 0i32;
        let mut beta_off = 0i32;
        if pps.deblocking_filter_control_present {
            let idc = r.get_ue()?;
            if idc > 2 {
                return Err("invalid deblocking_filter_idc");
            }
            if idc != 1 {
                let alpha_div2 = r.get_se()?;
                let beta_div2 = r.get_se()?;
                if !(-6..=6).contains(&alpha_div2) || !(-6..=6).contains(&beta_div2) {
                    return Err("deblocking offset out of range");
                }
                alpha_off = alpha_div2 * 2;
                beta_off = beta_div2 * 2;
            }
            deblock_enabled = idc != 1;
        }
        if r.overrun() {
            return Err("slice header overrun");
        }

        // Build list0 from decoded reference pictures.
        let max_frame_num = sps.max_frame_num;
        let mut shorts: Vec<(i64, usize)> = Vec::new();
        let mut longs: Vec<(u32, usize)> = Vec::new();
        for (i, rp) in self.refs.iter().enumerate() {
            if rp.long_term {
                longs.push((rp.long_term_idx, i));
            } else {
                let mut diff = rp.frame_num as i64 - frame_num as i64;
                if max_frame_num != 0 && diff > 0 {
                    diff -= max_frame_num as i64;
                }
                shorts.push((diff, i));
            }
        }
        shorts.sort_by(|a, b| b.0.cmp(&a.0));
        longs.sort_by(|a, b| a.0.cmp(&b.0));
        let mut list0: Vec<usize> = Vec::with_capacity(shorts.len() + longs.len());
        for &(_, idx) in &shorts {
            list0.push(idx);
        }
        for &(_, idx) in &longs {
            list0.push(idx);
        }
        // Apply list0 reordering operations.
        let mut insert_pos = 0usize;
        for &(idc, val) in &reorder_ops {
            let target_frame = if max_frame_num != 0 {
                let diff = (val as i64) + 1;
                if idc == 0 {
                    (frame_num as i64 - diff).rem_euclid(max_frame_num as i64) as u32
                } else {
                    (frame_num as i64 + diff).rem_euclid(max_frame_num as i64) as u32
                }
            } else {
                0
            };
            let found = list0.iter().position(|&ri| {
                let rp = &self.refs[ri];
                if rp.long_term {
                    false
                } else if idc == 0 {
                    rp.frame_num == target_frame
                } else {
                    // Positive list modification is only used around frame_num wrap.
                    let mut d = rp.frame_num as i64 - frame_num as i64;
                    if max_frame_num != 0 {
                        let m = max_frame_num as i64;
                        d = ((d % m) + m) % m;
                        d == (val as i64 + 1) % m
                    } else {
                        false
                    }
                }
            });
            let Some(pos) = found else {
                return Err("ref_pic_list_modification target missing");
            };
            if pos < insert_pos {
                insert_pos += 1;
                continue;
            }
            let item = list0.remove(pos);
            if insert_pos <= list0.len() {
                list0.insert(insert_pos, item);
            } else {
                list0.push(item);
            }
            insert_pos += 1;
        }
        if slice_type != 2 && list0.is_empty() {
            return Err("P slice with no reference pictures");
        }
        let slice_id = self.next_slice_id;
        self.next_slice_id = self.next_slice_id.wrapping_add(1).max(1);

        let mut pic = decode_picture(
            &mut r,
            &sps,
            &pps,
            &self.refs,
            &list0,
            slice_type,
            slice_qp,
            deblock_enabled,
            alpha_off,
            beta_off,
            slice_id,
            ref_count_l0,
        )?;
        // The filter is applied after the whole picture is reconstructed.
        deblock_picture(&mut pic, &pps, deblock_enabled, alpha_off, beta_off);

        // Apply reference picture marking after decoding the current picture.
        if idr {
            self.refs.clear();
        } else {
            for mm in &mmcos {
                match mm.op {
                    1 => {
                        let diff = (mm.a as u32) + 1;
                        let target = if max_frame_num != 0 {
                            (frame_num + max_frame_num - (diff % max_frame_num)) % max_frame_num
                        } else {
                            0
                        };
                        self.refs.retain(|rp| rp.long_term || rp.frame_num != target);
                    }
                    5 => {
                        self.refs.clear();
                    }
                    _ => {}
                }
            }
        }
        if nal_ref_idc != 0 {
            let long_term = idr_long_term;
            self.refs.push(RefPic {
                pic: pic.clone(),
                frame_num,
                long_term,
                long_term_idx: idr_long_term_idx,
            });
            // Sliding-window reference management.
            let max_refs = sps.max_num_ref_frames as usize;
            let mut short_count = self.refs.iter().filter(|r| !r.long_term).count();
            if short_count > max_refs {
                let mut idx = 0usize;
                while idx < self.refs.len() && short_count > max_refs {
                    if !self.refs[idx].long_term {
                        self.refs.remove(idx);
                        short_count -= 1;
                    } else {
                        idx += 1;
                    }
                }
            }
            if self.refs.len() > 32 {
                let excess = self.refs.len() - 32;
                self.refs.drain(0..excess);
            }
        }
        let _ = poc_lsb;
        let frame = picture_to_yuv(&pic, &sps);
        out.push(frame);
        Ok(())
    }
}

impl Default for Decoder {
    fn default() -> Self {
        Self::new()
    }
}

fn picture_to_yuv(pic: &Picture, sps: &Sps) -> YuvFrame {
    let vw = sps.visible_width.min(pic.width());
    let vh = sps.visible_height.min(pic.height());
    let w = pic.width();
    let mut y = Vec::with_capacity(vw * vh);
    for row in 0..vh {
        y.extend_from_slice(&pic.y[row * w..row * w + vw]);
    }
    let cw_full = pic.cw();
    let cvw = vw / 2;
    let cvh = vh / 2;
    let mut u = Vec::with_capacity(cvw * cvh);
    let mut v = Vec::with_capacity(cvw * cvh);
    for row in 0..cvh {
        u.extend_from_slice(&pic.u[row * cw_full..row * cw_full + cvw]);
        v.extend_from_slice(&pic.v[row * cw_full..row * cw_full + cvw]);
    }
    YuvFrame::new(vw, vh, y, u, v)
}

fn n_to_coord(n: usize) -> (usize, usize) {
    let i8x8 = n >> 2;
    let i4 = n & 3;
    let bx = (i4 & 1) + 2 * (i8x8 & 1);
    let by = (i4 >> 1) + 2 * (i8x8 >> 1);
    (bx, by)
}

fn dequant_qmul(pps: &Pps, cqm: usize, qp: i32) -> [i32; 16] {
    let shift = qp / 6 + 2;
    let rem = (qp % 6) as usize;
    let mut q = [0i32; 16];
    for r in 0..16 {
        let scale = pps.scaling_matrix4[cqm][r];
        q[r] = (DEQUANT4_INIT[rem][(r & 1) + ((r >> 2) & 1)] * scale) << shift;
    }
    q
}

fn chroma_qp_cur(pps: &Pps, plane: usize, qp: i32) -> i32 {
    let idx = (qp + pps.chroma_qp_index_offset[plane]).clamp(0, 51) as usize;
    CHROMA_QP[idx]
}

fn luma_dc_transform(levels: &[i32; 16], qmul_dc: i32) -> [i32; 16] {
    let mut tmp = [0i32; 16];
    for x in 0..4 {
        let a = levels[x];
        let b = levels[4 + x];
        let c = levels[8 + x];
        let d = levels[12 + x];
        let z0 = a.wrapping_add(b);
        let z1 = a.wrapping_sub(b);
        let z2 = c.wrapping_sub(d);
        let z3 = c.wrapping_add(d);
        tmp[x] = z0.wrapping_add(z3);
        tmp[4 + x] = z0.wrapping_sub(z3);
        tmp[8 + x] = z1.wrapping_sub(z2);
        tmp[12 + x] = z1.wrapping_add(z2);
    }
    let mut out = [0i32; 16];
    let qm = qmul_dc as i64;
    for y in 0..4 {
        let a = tmp[y * 4];
        let b = tmp[y * 4 + 1];
        let c = tmp[y * 4 + 2];
        let d = tmp[y * 4 + 3];
        let z0 = a.wrapping_add(b);
        let z1 = a.wrapping_sub(b);
        let z2 = c.wrapping_sub(d);
        let z3 = c.wrapping_add(d);
        let vals = [
            z0.wrapping_add(z3),
            z0.wrapping_sub(z3),
            z1.wrapping_sub(z2),
            z1.wrapping_add(z2),
        ];
        for x in 0..4 {
            out[y * 4 + x] = (((vals[x] as i64) * qm + 128) >> 8) as i32;
        }
    }
    out
}

fn chroma_dc_transform(levels: &[i32; 4], qmul_dc: i32) -> [i32; 4] {
    let a = levels[0];
    let b = levels[1];
    let c = levels[2];
    let d = levels[3];
    let e = a.wrapping_sub(b);
    let a2 = a.wrapping_add(b);
    let b2 = c.wrapping_sub(d);
    let c2 = c.wrapping_add(d);
    let qm = qmul_dc;
    [
        a2.wrapping_add(c2).wrapping_mul(qm) >> 7,
        e.wrapping_add(b2).wrapping_mul(qm) >> 7,
        a2.wrapping_sub(c2).wrapping_mul(qm) >> 7,
        e.wrapping_sub(b2).wrapping_mul(qm) >> 7,
    ]
}

fn idct_add_block(plane: &mut [u8], stride: usize, x0: usize, y0: usize, block: &[i32; 16]) {
    let mut tmp = [0i32; 16];
    for y in 0..4 {
        let c0 = block[y * 4];
        let c1 = block[y * 4 + 1];
        let c2 = block[y * 4 + 2];
        let c3 = block[y * 4 + 3];
        let e0 = c0.wrapping_add(c2);
        let e1 = c0.wrapping_sub(c2);
        let e2 = (c1 >> 1).wrapping_sub(c3);
        let e3 = c1.wrapping_add(c3 >> 1);
        tmp[y * 4] = e0.wrapping_add(e3);
        tmp[y * 4 + 1] = e1.wrapping_add(e2);
        tmp[y * 4 + 2] = e1.wrapping_sub(e2);
        tmp[y * 4 + 3] = e0.wrapping_sub(e3);
    }
    for x in 0..4 {
        let c0 = tmp[x];
        let c1 = tmp[4 + x];
        let c2 = tmp[8 + x];
        let c3 = tmp[12 + x];
        let e0 = c0.wrapping_add(c2);
        let e1 = c0.wrapping_sub(c2);
        let e2 = (c1 >> 1).wrapping_sub(c3);
        let e3 = c1.wrapping_add(c3 >> 1);
        let f = [
            e0.wrapping_add(e3),
            e1.wrapping_add(e2),
            e1.wrapping_sub(e2),
            e0.wrapping_sub(e3),
        ];
        for y in 0..4 {
            let idx = (y0 + y) * stride + x0 + x;
            let v = plane[idx] as i32 + ((f[y] + 32) >> 6);
            plane[idx] = v.clamp(0, 255) as u8;
        }
    }
}

fn neighbor_luma_nnz(
    pic: &Picture,
    cur_nnz: &[u8; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    bx: usize,
    by: usize,
    constrained: bool,
    cur_intra: bool,
) -> u32 {
    let left = if bx > 0 {
        cur_nnz[by * 4 + bx - 1] as u32
    } else if cur_mbx > 0 {
        let n = pic.mb_idx(cur_mbx - 1, cur_mby);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && !(constrained && cur_intra && !pic.mb_intra[n])
        {
            pic.nnz_luma[n][by * 4 + 3] as u32
        } else {
            64
        }
    } else {
        64
    };
    let top = if by > 0 {
        cur_nnz[(by - 1) * 4 + bx] as u32
    } else if cur_mby > 0 {
        let n = pic.mb_idx(cur_mbx, cur_mby - 1);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && !(constrained && cur_intra && !pic.mb_intra[n])
        {
            pic.nnz_luma[n][12 + bx] as u32
        } else {
            64
        }
    } else {
        64
    };
    let sum = left + top;
    if sum < 64 {
        (sum + 1) >> 1
    } else {
        sum & 31
    }
}

fn neighbor_chroma_nnz(
    pic: &Picture,
    cur_plane_nnz: &[u8; 4],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    cx: usize,
    cy: usize,
    constrained: bool,
    cur_intra: bool,
    plane: usize,
) -> u32 {
    let left = if cx > 0 {
        cur_plane_nnz[cy * 2 + cx - 1] as u32
    } else if cur_mbx > 0 {
        let n = pic.mb_idx(cur_mbx - 1, cur_mby);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && !(constrained && cur_intra && !pic.mb_intra[n])
        {
            pic.nnz_chroma[n][plane][cy * 2 + 1] as u32
        } else {
            64
        }
    } else {
        64
    };
    let top = if cy > 0 {
        cur_plane_nnz[(cy - 1) * 2 + cx] as u32
    } else if cur_mby > 0 {
        let n = pic.mb_idx(cur_mbx, cur_mby - 1);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && !(constrained && cur_intra && !pic.mb_intra[n])
        {
            pic.nnz_chroma[n][plane][2 + cx] as u32
        } else {
            64
        }
    } else {
        64
    };
    let sum = left + top;
    if sum < 64 {
        (sum + 1) >> 1
    } else {
        sum & 31
    }
}

fn pred_intra_mode(
    pic: &Picture,
    cur_modes: &[u8; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    bx: usize,
    by: usize,
    constrained: bool,
) -> u8 {
    let left: i8 = if bx > 0 {
        cur_modes[by * 4 + bx - 1] as i8
    } else if cur_mbx > 0 {
        let n = pic.mb_idx(cur_mbx - 1, cur_mby);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && (!constrained || pic.mb_intra[n])
        {
            if pic.mb_i4x4[n] {
                pic.intra_modes[n][by * 4 + 3] as i8
            } else {
                2
            }
        } else {
            -1
        }
    } else {
        -1
    };
    let top: i8 = if by > 0 {
        cur_modes[(by - 1) * 4 + bx] as i8
    } else if cur_mby > 0 {
        let n = pic.mb_idx(cur_mbx, cur_mby - 1);
        if pic.mb_decoded[n]
            && pic.mb_slice_id[n] == slice_id
            && (!constrained || pic.mb_intra[n])
        {
            if pic.mb_i4x4[n] {
                pic.intra_modes[n][12 + bx] as i8
            } else {
                2
            }
        } else {
            -1
        }
    } else {
        -1
    };
    let m = left.min(top);
    if m < 0 {
        2
    } else {
        m as u8
    }
}

fn get_cell(
    cur: &Picture,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
    cur_ready: &[bool; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    gx: i32,
    gy: i32,
) -> (i8, [i16; 2]) {
    if gx < 0 || gy < 0 {
        return (PART_NOT_AVAILABLE, [0, 0]);
    }
    let gx = gx as usize;
    let gy = gy as usize;
    if gx >= cur.mbw * 4 || gy >= cur.mbh * 4 {
        return (PART_NOT_AVAILABLE, [0, 0]);
    }
    let sx = gx / 4;
    let sy = gy / 4;
    let r = (gy % 4) * 4 + (gx % 4);
    if sx == cur_mbx && sy == cur_mby {
        if cur_ready[r] {
            (cur_ref[r], cur_mv[r])
        } else {
            (PART_NOT_AVAILABLE, [0, 0])
        }
    } else {
        let n = sy * cur.mbw + sx;
        if !cur.mb_decoded[n] || cur.mb_slice_id[n] != slice_id {
            (PART_NOT_AVAILABLE, [0, 0])
        } else if cur.mb_intra[n] {
            (LIST_NOT_USED, [0, 0])
        } else {
            (cur.ref_idx[n][r], cur.mv[n][r])
        }
    }
}

fn mid_pred(a: [i16; 2], b: [i16; 2], c: [i16; 2]) -> [i16; 2] {
    let mut out = [0i16; 2];
    for k in 0..2 {
        let av = a[k] as i32;
        let bv = b[k] as i32;
        let cv = c[k] as i32;
        out[k] = (av + bv + cv - av.min(bv).min(cv) - av.max(bv).max(cv)) as i16;
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn pred_motion(
    cur: &Picture,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
    cur_ready: &[bool; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    bx: usize,
    by: usize,
    part_width: usize,
    target_ref: i8,
) -> [i16; 2] {
    let gx = (cur_mbx * 4 + bx) as i32;
    let gy = (cur_mby * 4 + by) as i32;
    let top = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx, gy - 1);
    let left = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy);
    let mut diag = get_cell(
        cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id,
        gx + part_width as i32, gy - 1,
    );
    if diag.0 == PART_NOT_AVAILABLE {
        diag = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy - 1);
    }
    let match_count = (diag.0 == target_ref) as i32
        + (top.0 == target_ref) as i32
        + (left.0 == target_ref) as i32;
    if match_count > 1 {
        mid_pred(top.1, left.1, diag.1)
    } else if match_count == 1 {
        if top.0 == target_ref {
            top.1
        } else if left.0 == target_ref {
            left.1
        } else {
            diag.1
        }
    } else if top.0 == PART_NOT_AVAILABLE && diag.0 == PART_NOT_AVAILABLE && left.0 != PART_NOT_AVAILABLE {
        left.1
    } else {
        mid_pred(top.1, left.1, diag.1)
    }
}

#[allow(clippy::too_many_arguments)]
fn pred_16x8_motion(
    cur: &Picture,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
    cur_ready: &[bool; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    by: usize,
    target_ref: i8,
) -> [i16; 2] {
    let gx = (cur_mbx * 4) as i32;
    let gy = (cur_mby * 4 + by) as i32;
    if by == 0 {
        let top = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx, gy - 1);
        if top.0 == target_ref {
            return top.1;
        }
    } else {
        let left = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy);
        if left.0 == target_ref {
            return left.1;
        }
    }
    pred_motion(
        cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id,
        0, by, 4, target_ref,
    )
}

#[allow(clippy::too_many_arguments)]
fn pred_8x16_motion(
    cur: &Picture,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
    cur_ready: &[bool; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
    i: usize,
    target_ref: i8,
) -> [i16; 2] {
    if i == 0 {
        let gx = (cur_mbx * 4) as i32;
        let gy = (cur_mby * 4) as i32;
        let left = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy);
        if left.0 == target_ref {
            return left.1;
        }
    } else {
        let gx = (cur_mbx * 4) as i32;
        let gy = (cur_mby * 4) as i32;
        // fetch_diagonal for block (2,0) with part_width 2.
        let mut diag = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx + 4, gy - 1);
        if diag.0 == PART_NOT_AVAILABLE {
            diag = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx + 1, gy - 1);
        }
        if diag.0 == target_ref {
            return diag.1;
        }
    }
    pred_motion(
        cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id,
        if i == 0 { 0 } else { 2 }, 0, 2, target_ref,
    )
}

#[allow(clippy::too_many_arguments)]
fn pred_pskip_motion(
    cur: &Picture,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
    cur_ready: &[bool; 16],
    cur_mbx: usize,
    cur_mby: usize,
    slice_id: u32,
) -> [i16; 2] {
    let gx = (cur_mbx * 4) as i32;
    let gy = (cur_mby * 4) as i32;
    let left = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy);
    if left.0 == PART_NOT_AVAILABLE {
        return [0, 0];
    }
    if left.0 == 0 && left.1 == [0, 0] {
        return [0, 0];
    }
    let top = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx, gy - 1);
    if top.0 == PART_NOT_AVAILABLE {
        return [0, 0];
    }
    if top.0 == 0 && top.1 == [0, 0] {
        return [0, 0];
    }
    let mut diag = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx + 4, gy - 1);
    if diag.0 == PART_NOT_AVAILABLE {
        diag = get_cell(cur, cur_ref, cur_mv, cur_ready, cur_mbx, cur_mby, slice_id, gx - 1, gy - 1);
    }
    let match_count = (diag.0 == 0) as i32 + (top.0 == 0) as i32 + (left.0 == 0) as i32;
    if match_count == 1 {
        if left.0 == 0 {
            left.1
        } else if top.0 == 0 {
            top.1
        } else {
            diag.1
        }
    } else {
        mid_pred(left.1, top.1, diag.1)
    }
}

fn read_ref_idx(r: &mut BitReader, rc: u32) -> Result<i32> {
    if rc == 0 {
        return Err("zero active reference count");
    }
    if rc == 1 {
        Ok(0)
    } else if rc == 2 {
        let b = r.read_bit();
        if r.overrun() {
            return Err("bitstream overrun");
        }
        Ok((b as i32) ^ 1)
    } else {
        let v = r.get_ue()?;
        if v >= rc {
            return Err("ref_idx overflow");
        }
        Ok(v as i32)
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_cells(
    cur_ref: &mut [i8; 16],
    cur_mv: &mut [[i16; 2]; 16],
    cur_ready: &mut [bool; 16],
    bx0: usize,
    by0: usize,
    w: usize,
    h: usize,
    refv: i8,
    mv: [i16; 2],
) {
    for y in by0..(by0 + h) {
        for x in bx0..(bx0 + w) {
            let r = y * 4 + x;
            cur_ref[r] = refv;
            cur_mv[r] = mv;
            cur_ready[r] = true;
        }
    }
}

fn reconstruct_inter_mb(
    pic: &mut Picture,
    refs: &[RefPic],
    list0: &[usize],
    mbx: usize,
    mby: usize,
    cur_ref: &[i8; 16],
    cur_mv: &[[i16; 2]; 16],
) -> Result<()> {
    for by in 0..4 {
        for bx in 0..4 {
            let r = by * 4 + bx;
            let ri = cur_ref[r];
            if ri < 0 || ri as usize >= list0.len() {
                return Err("reference index not available");
            }
            let refp = &refs[list0[ri as usize]].pic;
            let mv = cur_mv[r];
            let px = mbx * 16 + bx * 4;
            let py = mby * 16 + by * 4;
            mc_luma_4x4(pic, px, py, refp, mv[0] as i32, mv[1] as i32);
            let cx = mbx * 8 + bx * 2;
            let cy = mby * 8 + by * 2;
            mc_chroma_block(pic, 0, cx, cy, 2, 2, refp, mv[0] as i32, mv[1] as i32);
            mc_chroma_block(pic, 1, cx, cy, 2, 2, refp, mv[0] as i32, mv[1] as i32);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn decode_picture(
    r: &mut BitReader,
    sps: &Sps,
    pps: &Pps,
    refs: &[RefPic],
    list0: &[usize],
    slice_type: u8,
    slice_qp: i32,
    deblock_enabled: bool,
    alpha_off: i32,
    beta_off: i32,
    slice_id: u32,
    ref_count_l0: u32,
) -> Result<Picture> {
    let _ = (deblock_enabled, alpha_off, beta_off);
    let mbw = sps.mb_width;
    let mbh = sps.mb_height;
    let mb_num = mbw * mbh;
    let mut pic = Picture::new(mbw, mbh);
    let mut running_qp = slice_qp;
    let mut mb_skip_run: i32 = -1;
    let constrained = pps.constrained_intra_pred;

    for mby in 0..mbh {
        for mbx in 0..mbw {
            let mb = mby * mbw + mbx;
            let mut cur_ref = [-1i8; 16];
            let mut cur_mv = [[0i16; 2]; 16];
            let mut cur_ready = [false; 16];
            let mut cur_nnz = [0u8; 16];
            let mut cur_cnnz = [[0u8; 4]; 2];
            let mut cur_modes = [2u8; 16];
            let mut cur_blocks = [[0i32; 16]; 16];
            let mut chroma_blocks = [[[0i32; 16]; 4]; 2];
            let mut chroma_dc_coeff = [[0i32; 4]; 2];
            let mut is_intra = false;
            let mut is_i16 = false;
            let mut is_i4 = false;
            let mut is_pcm = false;
            let mut i16_pred_mode = 0u8;
            let mut chroma_mode = 0u8;
            let mut cbp = 0u32;
            let mb_qp;

            // P-slice skip run.
            let mut is_skip = false;
            if slice_type == 0 {
                if mb_skip_run == -1 {
                    let v = r.get_ue()?;
                    if v > mb_num as u32 {
                        return Err("mb_skip_run too large");
                    }
                    mb_skip_run = v as i32;
                }
                if mb_skip_run > 0 {
                    mb_skip_run -= 1;
                    is_skip = true;
                } else {
                    mb_skip_run = -1;
                }
            }

            if is_skip {
                let mv = pred_pskip_motion(
                    &pic, &cur_ref, &cur_mv, &cur_ready, mbx, mby, slice_id,
                );
                for rr in 0..16 {
                    cur_ref[rr] = 0;
                    cur_mv[rr] = mv;
                    cur_ready[rr] = true;
                }
                reconstruct_inter_mb(&mut pic, refs, list0, mbx, mby, &cur_ref, &cur_mv)?;
                pic.mb_slice_id[mb] = slice_id;
                pic.mb_intra[mb] = false;
                pic.mb_i4x4[mb] = false;
                pic.mb_decoded[mb] = true;
                pic.qp[mb] = running_qp;
                pic.nnz_luma[mb] = [0u8; 16];
                pic.nnz_chroma[mb] = [[0u8; 4]; 2];
                pic.intra_modes[mb] = [2u8; 16];
                pic.mv[mb] = cur_mv;
                pic.ref_idx[mb] = cur_ref;
                continue;
            }

            let mb_type_code = r.get_ue()?;
            let mut inter_type = 99u32;
            let mut intra_index = 0u32;
            if slice_type == 2 {
                if mb_type_code > 25 {
                    return Err("invalid I mb_type");
                }
                intra_index = mb_type_code;
            } else {
                if mb_type_code < 5 {
                    inter_type = mb_type_code;
                    is_intra = false;
                } else {
                    intra_index = mb_type_code - 5;
                    if intra_index > 25 {
                        return Err("invalid P mb_type");
                    }
                    is_intra = true;
                }
            }
            if slice_type == 2 {
                is_intra = true;
            }

            if is_intra {
                if intra_index == 25 {
                    is_pcm = true;
                } else if intra_index == 0 {
                    is_i4 = true;
                } else {
                    is_i16 = true;
                    let info = I16_MB_INFO[(intra_index - 1) as usize];
                    i16_pred_mode = info[0] as u8;
                    cbp = info[1] as u32;
                }
            }

            // Parse motion for P inter macroblocks.
            if !is_intra && !is_pcm {
                let rc = ref_count_l0;
                match inter_type {
                    0 => {
                        let refv = read_ref_idx(r, rc)?;
                        let pred = pred_motion(
                            &pic, &cur_ref, &cur_mv, &cur_ready, mbx, mby, slice_id,
                            0, 0, 4, refv as i8,
                        );
                        let mdx = r.get_se()?;
                        let mdy = r.get_se()?;
                        if r.overrun() {
                            return Err("bitstream overrun");
                        }
                        let mv = [
                            (pred[0] as i32 + mdx) as i16,
                            (pred[1] as i32 + mdy) as i16,
                        ];
                        fill_cells(&mut cur_ref, &mut cur_mv, &mut cur_ready, 0, 0, 4, 4, refv as i8, mv);
                    }
                    1 => {
                        let mut refs2 = [0i32; 2];
                        for i in 0..2 {
                            refs2[i] = read_ref_idx(r, rc)?;
                        }
                        for i in 0..2 {
                            let by = 2 * i;
                            let pred = pred_16x8_motion(
                                &pic, &cur_ref, &cur_mv, &cur_ready, mbx, mby, slice_id,
                                by, refs2[i] as i8,
                            );
                            let mdx = r.get_se()?;
                            let mdy = r.get_se()?;
                            if r.overrun() {
                                return Err("bitstream overrun");
                            }
                            let mv = [
                                (pred[0] as i32 + mdx) as i16,
                                (pred[1] as i32 + mdy) as i16,
                            ];
                            fill_cells(
                                &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                0, by, 4, 2, refs2[i] as i8, mv,
                            );
                        }
                    }
                    2 => {
                        let mut refs2 = [0i32; 2];
                        for i in 0..2 {
                            refs2[i] = read_ref_idx(r, rc)?;
                        }
                        for i in 0..2 {
                            let bx = 2 * i;
                            let pred = pred_8x16_motion(
                                &pic, &cur_ref, &cur_mv, &cur_ready, mbx, mby, slice_id,
                                i, refs2[i] as i8,
                            );
                            let mdx = r.get_se()?;
                            let mdy = r.get_se()?;
                            if r.overrun() {
                                return Err("bitstream overrun");
                            }
                            let mv = [
                                (pred[0] as i32 + mdx) as i16,
                                (pred[1] as i32 + mdy) as i16,
                            ];
                            fill_cells(
                                &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                bx, 0, 2, 4, refs2[i] as i8, mv,
                            );
                        }
                    }
                    3 | 4 => {
                        let is_ref0 = inter_type == 4;
                        let mut sub_types = [0u32; 4];
                        for i in 0..4 {
                            let t = r.get_ue()?;
                            if t > 3 {
                                return Err("invalid sub_mb_type");
                            }
                            sub_types[i] = t;
                        }
                        let mut sub_refs = [0i32; 4];
                        let rc_sub = if is_ref0 { 1 } else { rc };
                        for i in 0..4 {
                            sub_refs[i] = read_ref_idx(r, rc_sub)?;
                        }
                        for i in 0..4 {
                            let st = sub_types[i];
                            let block_width: usize = if st == 0 || st == 1 { 2 } else { 1 };
                            let count: usize = match st {
                                0 => 1,
                                1 | 2 => 2,
                                _ => 4,
                            };
                            let bx0 = (i & 1) * 2;
                            let by0 = (i >> 1) * 2;
                            for j in 0..count {
                                let index = 4 * i + block_width * j;
                                let (pbx, pby) = n_to_coord(index);
                                let pred = pred_motion(
                                    &pic, &cur_ref, &cur_mv, &cur_ready, mbx, mby, slice_id,
                                    pbx, pby, block_width, sub_refs[i] as i8,
                                );
                                let mdx = r.get_se()?;
                                let mdy = r.get_se()?;
                                if r.overrun() {
                                    return Err("bitstream overrun");
                                }
                                let mv = [
                                    (pred[0] as i32 + mdx) as i16,
                                    (pred[1] as i32 + mdy) as i16,
                                ];
                                let rv = sub_refs[i] as i8;
                                match st {
                                    0 => fill_cells(
                                        &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                        bx0, by0, 2, 2, rv, mv,
                                    ),
                                    1 => fill_cells(
                                        &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                        bx0, by0 + j, 2, 1, rv, mv,
                                    ),
                                    2 => fill_cells(
                                        &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                        bx0 + j, by0, 1, 2, rv, mv,
                                    ),
                                    _ => fill_cells(
                                        &mut cur_ref, &mut cur_mv, &mut cur_ready,
                                        pbx, pby, 1, 1, rv, mv,
                                    ),
                                }
                            }
                        }
                    }
                    _ => return Err("invalid P mb_type"),
                }
            }

            // Intra prediction syntax (modes and coded block pattern).
            if is_intra && !is_pcm {
                if is_i4 {
                    for n in 0..16 {
                        let (bx, by) = n_to_coord(n);
                        let rr = by * 4 + bx;
                        let pm = pred_intra_mode(
                            &pic, &cur_modes, mbx, mby, slice_id, bx, by, constrained,
                        );
                        let flag = r.read_bit();
                        if r.overrun() {
                            return Err("bitstream overrun");
                        }
                        let mode = if flag != 0 {
                            pm
                        } else {
                            let rem = r.read_bits(3) as u8;
                            let mut m = rem;
                            if rem >= pm {
                                m += 1;
                            }
                            m
                        };
                        if mode > 8 {
                            return Err("invalid intra4x4 mode");
                        }
                        cur_modes[rr] = mode;
                    }
                    let cm = r.get_ue()?;
                    if cm > 3 {
                        return Err("invalid chroma_pred_mode");
                    }
                    chroma_mode = cm as u8;
                    let cbp_code = r.get_ue()?;
                    if cbp_code > 47 {
                        return Err("cbp code too large");
                    }
                    cbp = GOLOMB_TO_INTRA4X4_CBP[cbp_code as usize] as u32;
                } else if is_i16 {
                    // pred mode and cbp come from I16_MB_INFO.
                    let cm = r.get_ue()?;
                    if cm > 3 {
                        return Err("invalid chroma_pred_mode");
                    }
                    chroma_mode = cm as u8;
                } else {
                    return Err("invalid intra macroblock type");
                }
            } else if !is_intra && !is_pcm {
                let cbp_code = r.get_ue()?;
                if cbp_code > 47 {
                    return Err("cbp code too large");
                }
                cbp = GOLOMB_TO_INTER_CBP[cbp_code as usize] as u32;
            }

            // I_PCM raw samples.
            if is_pcm {
                r.align_byte();
                if r.overrun() {
                    return Err("bitstream overrun");
                }
                let w = pic.width();
                let px0 = mbx * 16;
                let py0 = mby * 16;
                for i in 0..256usize {
                    let b = r.read_bits(8) as u8;
                    pic.y[(py0 + i / 16) * w + px0 + (i % 16)] = b;
                }
                let cw = pic.cw();
                let cpx0 = mbx * 8;
                let cpy0 = mby * 8;
                for i in 0..64usize {
                    let b = r.read_bits(8) as u8;
                    pic.u[(cpy0 + i / 8) * cw + cpx0 + (i % 8)] = b;
                }
                for i in 0..64usize {
                    let b = r.read_bits(8) as u8;
                    pic.v[(cpy0 + i / 8) * cw + cpx0 + (i % 8)] = b;
                }
                if r.overrun() {
                    return Err("bitstream overrun");
                }
                pic.mb_slice_id[mb] = slice_id;
                pic.mb_intra[mb] = true;
                pic.mb_i4x4[mb] = false;
                pic.mb_decoded[mb] = true;
                pic.qp[mb] = 0;
                pic.nnz_luma[mb] = [16u8; 16];
                pic.nnz_chroma[mb] = [[16u8; 4]; 2];
                pic.intra_modes[mb] = [2u8; 16];
                pic.mv[mb] = [[0i16; 2]; 16];
                pic.ref_idx[mb] = [-1i8; 16];
                continue;
            }

            // Residual data and QP update.
            if cbp != 0 || is_i16 {
                let dq = r.get_se()?;
                if r.overrun() {
                    return Err("bitstream overrun");
                }
                let mut qp = running_qp + dq;
                if qp < 0 {
                    qp += 52;
                }
                if qp > 51 {
                    qp -= 52;
                }
                if qp < 0 || qp > 51 {
                    return Err("QPY out of range");
                }
                running_qp = qp;
                mb_qp = qp;

                // Luma residual.
                let cqm_luma = if is_intra { 0 } else { 3 };
                let qmul_luma = dequant_qmul(pps, cqm_luma, mb_qp);
                if is_i16 {
                    let mut dc_levels = [0i32; 16];
                    let n_c_dc = neighbor_luma_nnz(
                        &pic, &[0u8; 16], mbx, mby, slice_id, 0, 0, constrained, true,
                    );
                    let _ = decode_residual(
                        r, 16, n_c_dc, false, &ZIGZAG, None, &mut dc_levels,
                    )?;
                    let dc_coeff = luma_dc_transform(&dc_levels, qmul_luma[0]);
                    if cbp & 15 != 0 {
                        let qmul_ac = dequant_qmul(pps, 0, mb_qp);
                        for i8x8 in 0..4 {
                            for i4x4 in 0..4 {
                                let n = 4 * i8x8 + i4x4;
                                let (bx, by) = n_to_coord(n);
                                let rr = by * 4 + bx;
                                let n_c = neighbor_luma_nnz(
                                    &pic, &cur_nnz, mbx, mby, slice_id, bx, by, constrained, true,
                                );
                                let mut blk = [0i32; 16];
                                let total = decode_residual(
                                    r, 15, n_c, false, &ZIGZAG[1..], Some(&qmul_ac), &mut blk,
                                )?;
                                cur_nnz[rr] = total as u8;
                                cur_blocks[rr] = blk;
                            }
                        }
                    }
                    for rr in 0..16 {
                        cur_blocks[rr][0] = dc_coeff[rr];
                    }
                } else if cbp & 15 != 0 {
                    for i8x8 in 0..4 {
                        if cbp & (1 << i8x8) != 0 {
                            for i4x4 in 0..4 {
                                let n = 4 * i8x8 + i4x4;
                                let (bx, by) = n_to_coord(n);
                                let rr = by * 4 + bx;
                                let n_c = neighbor_luma_nnz(
                                    &pic, &cur_nnz, mbx, mby, slice_id, bx, by, constrained, is_intra,
                                );
                                let mut blk = [0i32; 16];
                                let total = decode_residual(
                                    r, 16, n_c, false, &ZIGZAG, Some(&qmul_luma), &mut blk,
                                )?;
                                cur_nnz[rr] = total as u8;
                                cur_blocks[rr] = blk;
                            }
                        }
                    }
                }

                // Chroma residual.
                let qp_c = [
                    chroma_qp_cur(pps, 0, mb_qp),
                    chroma_qp_cur(pps, 1, mb_qp),
                ];
                if cbp & 0x30 != 0 {
                    for plane in 0..2 {
                        let mut dc_levels = [0i32; 4];
                        let total = decode_residual(
                            r, 4, 0, true, &[0, 1, 2, 3], None, &mut dc_levels,
                        )?;
                        let cqm = if is_intra { 1 + plane } else { 4 + plane };
                        let qm_c = dequant_qmul(pps, cqm, qp_c[plane]);
                        if total > 0 {
                            chroma_dc_coeff[plane] = chroma_dc_transform(&dc_levels, qm_c[0]);
                        }
                    }
                }
                if cbp & 0x20 != 0 {
                    for plane in 0..2 {
                        let cqm = if is_intra { 1 + plane } else { 4 + plane };
                        let qm_c = dequant_qmul(pps, cqm, qp_c[plane]);
                        for k in 0..4 {
                            let cx = k & 1;
                            let cy = k >> 1;
                            let n_c = neighbor_chroma_nnz(
                                &pic, &cur_cnnz[plane], mbx, mby, slice_id,
                                cx, cy, constrained, is_intra, plane,
                            );
                            let mut blk = [0i32; 16];
                            let total = decode_residual(
                                r, 15, n_c, false, &ZIGZAG[1..], Some(&qm_c), &mut blk,
                            )?;
                            cur_cnnz[plane][k] = total as u8;
                            chroma_blocks[plane][k] = blk;
                        }
                    }
                }
                if cbp & 0x30 != 0 {
                    for plane in 0..2 {
                        for k in 0..4 {
                            chroma_blocks[plane][k][0] = chroma_dc_coeff[plane][k];
                        }
                    }
                }
            } else {
                mb_qp = running_qp;
            }

            // Reconstruction.
            let top_avail = mby > 0
                && pic.mb_decoded[mb - mbw]
                && pic.mb_slice_id[mb - mbw] == slice_id
                && (!constrained || pic.mb_intra[mb - mbw]);
            let left_avail = mbx > 0
                && pic.mb_decoded[mb - 1]
                && pic.mb_slice_id[mb - 1] == slice_id
                && (!constrained || pic.mb_intra[mb - 1]);

            if is_intra {
                let lw = pic.width();
                let cw = pic.cw();
                if is_i4 {
                    for n in 0..16 {
                        let (bx, by) = n_to_coord(n);
                        let rr = by * 4 + bx;
                        let mode = cur_modes[rr];
                        predict_intra4x4(
                            &mut pic, mbx, mby, slice_id, n, mode,
                            top_avail, left_avail, constrained,
                        );
                        if cur_nnz[rr] > 0 {
                            idct_add_block(
                                &mut pic.y, lw,
                                mbx * 16 + bx * 4, mby * 16 + by * 4,
                                &cur_blocks[rr],
                            );
                        }
                    }
                } else {
                    // I_16x16: whole-block luma prediction first, then residual.
                    predict_intra16x16(
                        &mut pic, mbx, mby, slice_id, i16_pred_mode,
                        top_avail, left_avail, constrained,
                    );
                    for by in 0..4 {
                        for bx in 0..4 {
                            let rr = by * 4 + bx;
                            if cur_nnz[rr] > 0 || cur_blocks[rr][0] != 0 {
                                idct_add_block(
                                    &mut pic.y, lw,
                                    mbx * 16 + bx * 4, mby * 16 + by * 4,
                                    &cur_blocks[rr],
                                );
                            }
                        }
                    }
                }
                // Chroma prediction (DC/H/V/plane) then chroma residual.
                for plane in 0..2 {
                    predict_chroma(
                        &mut pic, mbx, mby, slice_id, chroma_mode,
                        top_avail, left_avail, constrained, plane,
                    );
                }
                for plane in 0..2 {
                    let stride = if plane == 0 { cw } else { cw };
                    for k in 0..4 {
                        let cx = k & 1;
                        let cy = k >> 1;
                        if cur_cnnz[plane][k] > 0 || chroma_blocks[plane][k][0] != 0 {
                            if plane == 0 {
                                idct_add_block(
                                    &mut pic.u, stride,
                                    mbx * 8 + cx * 4, mby * 8 + cy * 4,
                                    &chroma_blocks[plane][k],
                                );
                            } else {
                                idct_add_block(
                                    &mut pic.v, stride,
                                    mbx * 8 + cx * 4, mby * 8 + cy * 4,
                                    &chroma_blocks[plane][k],
                                );
                            }
                        }
                    }
                }
            } else {
                reconstruct_inter_mb(&mut pic, refs, list0, mbx, mby, &cur_ref, &cur_mv)?;
                let lw = pic.width();
                for rr in 0..16 {
                    if cur_nnz[rr] > 0 {
                        let bx = rr & 3;
                        let by = rr >> 2;
                        idct_add_block(
                            &mut pic.y, lw,
                            mbx * 16 + bx * 4, mby * 16 + by * 4,
                            &cur_blocks[rr],
                        );
                    }
                }
                let cw = pic.cw();
                for plane in 0..2 {
                    for k in 0..4 {
                        let cx = k & 1;
                        let cy = k >> 1;
                        if cur_cnnz[plane][k] > 0 || chroma_blocks[plane][k][0] != 0 {
                            if plane == 0 {
                                idct_add_block(
                                    &mut pic.u, cw,
                                    mbx * 8 + cx * 4, mby * 8 + cy * 4,
                                    &chroma_blocks[plane][k],
                                );
                            } else {
                                idct_add_block(
                                    &mut pic.v, cw,
                                    mbx * 8 + cx * 4, mby * 8 + cy * 4,
                                    &chroma_blocks[plane][k],
                                );
                            }
                        }
                    }
                }
            }

            pic.mb_slice_id[mb] = slice_id;
            pic.mb_intra[mb] = is_intra;
            pic.mb_i4x4[mb] = is_i4;
            pic.mb_decoded[mb] = true;
            pic.qp[mb] = mb_qp;
            pic.nnz_luma[mb] = cur_nnz;
            pic.nnz_chroma[mb] = cur_cnnz;
            pic.intra_modes[mb] = cur_modes;
            if is_intra {
                pic.mv[mb] = [[0i16; 2]; 16];
                pic.ref_idx[mb] = [-1i8; 16];
            } else {
                pic.mv[mb] = cur_mv;
                pic.ref_idx[mb] = cur_ref;
            }
        }
    }
    Ok(pic)
}
