//! H.264 SPS / PPS parsing (8-bit 4:2:0 baseline support).

use alloc::vec::Vec;

use super::bitreader::BitReader;
use super::tables::{DEFAULT_SCALING4, ZIGZAG};

#[derive(Clone)]
pub struct Sps {
    pub id: u8,
    pub profile_idc: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u32,
    pub bit_depth_luma: u32,
    pub bit_depth_chroma: u32,
    pub log2_max_frame_num: u32,
    pub max_frame_num: u32,
    pub pic_order_cnt_type: u32,
    pub log2_max_pic_order_cnt_lsb: u32,
    pub delta_pic_order_always_zero_flag: bool,
    pub offset_for_non_ref_pic: i32,
    pub offset_for_top_to_bottom_field: i32,
    pub offset_for_ref_frame: Vec<i32>,
    pub max_num_ref_frames: u32,
    pub mb_width: usize,
    pub mb_height: usize,
    pub frame_mbs_only_flag: bool,
    pub direct_8x8_inference_flag: bool,
    pub visible_width: usize,
    pub visible_height: usize,
    pub scaling_matrix_present: bool,
    pub scaling_matrix4: [[i32; 16]; 6],
}

#[derive(Clone)]
pub struct Pps {
    pub id: u8,
    pub sps_id: u8,
    pub entropy_coding_mode: bool,
    pub pic_order_present: bool,
    pub num_ref_idx_l0_default_minus1: u32,
    pub num_ref_idx_l1_default_minus1: u32,
    pub weighted_pred: bool,
    pub weighted_bipred_idc: u32,
    pub pic_init_qp: i32,
    /// [0] = Cb offset, [1] = Cr offset.
    pub chroma_qp_index_offset: [i32; 2],
    pub deblocking_filter_control_present: bool,
    pub constrained_intra_pred: bool,
    pub redundant_pic_cnt_present: bool,
    pub transform_8x8_mode: bool,
    pub scaling_matrix4: [[i32; 16]; 6],
}

fn skip_scaling_list(r: &mut BitReader) -> Result<(), &'static str> {
    let mut last = 8i32;
    let mut next = 8i32;
    for _ in 0..64 {
        if next != 0 {
            let v = r.get_se()?;
            if v < -128 || v > 127 {
                return Err("invalid scaling list delta");
            }
            next = (last + v) & 0xff;
        }
        if next != 0 {
            last = next;
        }
    }
    Ok(())
}

fn decode_scaling_list_4x4(
    r: &mut BitReader,
    out: &mut [i32; 16],
    jvt: &[i32; 16],
    fallback: &[i32; 16],
) -> Result<(), &'static str> {
    let present = r.read_bit() != 0;
    if !present {
        *out = *fallback;
        return Ok(());
    }
    let mut last = 8i32;
    let mut next = 8i32;
    for i in 0..16 {
        if next != 0 {
            let v = r.get_se()?;
            if v < -128 || v > 127 {
                return Err("invalid scaling list delta");
            }
            next = (last + v) & 0xff;
        }
        if i == 0 && next == 0 {
            *out = *jvt;
            return Ok(());
        }
        last = if next != 0 { next } else { last };
        out[ZIGZAG[i]] = last;
    }
    Ok(())
}

pub fn parse_sps(rbsp: &[u8]) -> Result<Sps, &'static str> {
    let mut r = BitReader::new(rbsp);
    let profile_idc = r.read_bits(8) as u8;
    let _constraints = r.read_bits(8);
    let level_idc = r.read_bits(8) as u8;
    let id = r.get_ue()?;
    if id >= 32 {
        return Err("SPS id out of range");
    }
    let mut chroma_format_idc = 1u32;
    let mut bit_depth_luma = 8u32;
    let mut bit_depth_chroma = 8u32;
    let mut scaling_matrix_present = false;
    let mut scaling_matrix4 = [[16i32; 16]; 6];
    let high = matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 144
    );
    if high {
        chroma_format_idc = r.get_ue()?;
        if chroma_format_idc > 3 {
            return Err("invalid chroma_format_idc");
        }
        if chroma_format_idc == 3 {
            let _separate_colour_plane_flag = r.read_bit();
            if _separate_colour_plane_flag != 0 {
                return Err("separate colour planes unsupported");
            }
        }
        bit_depth_luma = 8 + r.get_ue()?;
        bit_depth_chroma = 8 + r.get_ue()?;
        let _qpprime_y_zero_transform_bypass = r.read_bit();
        let seq_scaling_matrix_present = r.read_bit() != 0;
        if seq_scaling_matrix_present {
            decoding_scaling_sps(&mut r, &mut scaling_matrix4)?;
            scaling_matrix_present = true;
        }
    }
    if r.overrun() {
        return Err("SPS overrun");
    }
    let log2_max_frame_num = r.get_ue()? + 4;
    if log2_max_frame_num > 16 {
        return Err("log2_max_frame_num too large");
    }
    let pic_order_cnt_type = r.get_ue()?;
    if pic_order_cnt_type > 2 {
        return Err("invalid pic_order_cnt_type");
    }
    let mut log2_max_pic_order_cnt_lsb = 0u32;
    let mut delta_pic_order_always_zero_flag = false;
    let mut offset_for_non_ref_pic = 0i32;
    let mut offset_for_top_to_bottom_field = 0i32;
    let mut offset_for_ref_frame = Vec::new();
    match pic_order_cnt_type {
        0 => {
            log2_max_pic_order_cnt_lsb = r.get_ue()? + 4;
            if log2_max_pic_order_cnt_lsb > 16 {
                return Err("log2_max_pic_order_cnt_lsb too large");
            }
        }
        1 => {
            delta_pic_order_always_zero_flag = r.read_bit() != 0;
            offset_for_non_ref_pic = r.get_se()?;
            offset_for_top_to_bottom_field = r.get_se()?;
            let cnt = r.get_ue()?;
            if cnt > 256 {
                return Err("POC cycle too long");
            }
            offset_for_ref_frame.reserve(cnt as usize);
            for _ in 0..cnt {
                offset_for_ref_frame.push(r.get_se()?);
            }
        }
        _ => {}
    }
    let max_num_ref_frames = r.get_ue()?;
    let _gaps = r.read_bit();
    let pic_width_in_mbs_minus1 = r.get_ue()?;
    let pic_height_in_map_units_minus1 = r.get_ue()?;
    let frame_mbs_only_flag = r.read_bit() != 0;
    if r.overrun() {
        return Err("SPS overrun");
    }
    if !frame_mbs_only_flag {
        let mb_adaptive = r.read_bit();
        if mb_adaptive != 0 {
            return Err("MBAFF unsupported");
        }
        return Err("interlaced H.264 unsupported");
    }
    let direct_8x8_inference_flag = r.read_bit() != 0;
    let frame_cropping_flag = r.read_bit() != 0;
    let mb_width = (pic_width_in_mbs_minus1 as usize) + 1;
    let mb_height = (pic_height_in_map_units_minus1 as usize) + 1;
    if mb_width == 0 || mb_height == 0 || mb_width > 256 || mb_height > 256 {
        return Err("invalid SPS dimensions");
    }
    let coded_w = mb_width * 16;
    let coded_h = mb_height * 16;
    let mut visible_width = coded_w;
    let mut visible_height = coded_h;
    if frame_cropping_flag {
        let crop_left = r.get_ue()? as usize;
        let crop_right = r.get_ue()? as usize;
        let crop_top = r.get_ue()? as usize;
        let crop_bottom = r.get_ue()? as usize;
        let unit_x = if chroma_format_idc == 1 || chroma_format_idc == 2 { 2 } else { 1 };
        let unit_y = if chroma_format_idc == 1 { 2 } else { 1 };
        let cw = (crop_left + crop_right) * unit_x;
        let ch = (crop_top + crop_bottom) * unit_y;
        if cw >= coded_w || ch >= coded_h {
            return Err("invalid frame cropping");
        }
        visible_width = coded_w - cw;
        visible_height = coded_h - ch;
    }
    let _vui_present = r.read_bit();
    if r.overrun() {
        return Err("SPS overrun");
    }
    if bit_depth_luma != 8 || bit_depth_chroma != 8 {
        return Err("only 8-bit H.264 supported");
    }
    if chroma_format_idc != 1 {
        return Err("only 4:2:0 H.264 supported");
    }
    Ok(Sps {
        id: id as u8,
        profile_idc,
        level_idc,
        chroma_format_idc,
        bit_depth_luma,
        bit_depth_chroma,
        log2_max_frame_num,
        max_frame_num: 1u32 << log2_max_frame_num,
        pic_order_cnt_type,
        log2_max_pic_order_cnt_lsb,
        delta_pic_order_always_zero_flag,
        offset_for_non_ref_pic,
        offset_for_top_to_bottom_field,
        offset_for_ref_frame,
        max_num_ref_frames,
        mb_width,
        mb_height,
        frame_mbs_only_flag,
        direct_8x8_inference_flag,
        visible_width,
        visible_height,
        scaling_matrix_present,
        scaling_matrix4,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::bitreader::rbsp_from_ebsp;

    const SPS: [u8; 22] = [
        0x67, 0x42, 0xc0, 0x0a, 0xdb, 0x18, 0x9b, 0x01, 0x10, 0x00, 0x00, 0x03,
        0x00, 0x10, 0x00, 0x00, 0x03, 0x01, 0x40, 0xf1, 0x22, 0x6e,
    ];
    const PPS: [u8; 5] = [0x68, 0xca, 0x80, 0x8c, 0xb2];

    #[test]
    fn baseline_sps_and_pps_parse() {
        let rbsp = rbsp_from_ebsp(&SPS[1..]);
        let sps = parse_sps(&rbsp).expect("sps");
        assert_eq!(sps.id, 0);
        assert_eq!(sps.profile_idc, 66);
        assert_eq!(sps.level_idc, 10);
        assert_eq!(sps.mb_width, 6);
        assert_eq!(sps.mb_height, 4);
        assert_eq!(sps.visible_width, 96);
        assert_eq!(sps.visible_height, 64);
        assert!(sps.frame_mbs_only_flag);
        assert_eq!(sps.chroma_format_idc, 1);
        assert!(sps.max_num_ref_frames <= 16);
        assert_eq!(sps.bit_depth_luma, 8);
        assert_eq!(sps.bit_depth_chroma, 8);
        assert_eq!(sps.offset_for_non_ref_pic, 0);
        assert_eq!(sps.offset_for_top_to_bottom_field, 0);
        assert!(sps.offset_for_ref_frame.is_empty());
        assert!(sps.direct_8x8_inference_flag);
        let pps = parse_pps(&rbsp_from_ebsp(&PPS[1..]), &sps).expect("pps");
        assert_eq!(pps.id, 0);
        assert_eq!(pps.sps_id, 0);
        assert!(!pps.entropy_coding_mode);
        assert!(!pps.weighted_pred);
        assert!(pps.deblocking_filter_control_present);
        assert!(!pps.constrained_intra_pred);
        assert!((0..=51).contains(&pps.pic_init_qp));
        assert!(pps.num_ref_idx_l1_default_minus1 <= 31);
        assert_eq!(pps.weighted_bipred_idc, 0);
        assert!(!pps.transform_8x8_mode);
    }

    #[test]
    fn rejects_empty_or_truncated_sps() {
        assert!(parse_sps(&[]).is_err());
        assert!(parse_sps(&[0x42, 0xc0, 0x0a, 0x00]).is_err());
    }
}

fn decoding_scaling_sps(
    r: &mut BitReader,
    out: &mut [[i32; 16]; 6],
) -> Result<(), &'static str> {
    let default0: [i32; 16] = DEFAULT_SCALING4[0].map(|v| v as i32);
    let default1: [i32; 16] = DEFAULT_SCALING4[1].map(|v| v as i32);
    let mut mats = [[16i32; 16]; 8];
    for i in 0..8 {
        let present = r.read_bit() != 0;
        if i < 6 {
            if !present {
                mats[i] = if i < 3 { default0 } else { default1 };
                if i == 1 { mats[i] = mats[0]; }
                if i == 2 { mats[i] = mats[1]; }
                if i == 4 { mats[i] = mats[3]; }
                if i == 5 { mats[i] = mats[4]; }
            } else {
                let jvt = if i < 3 { default0 } else { default1 };
                let fb = if i == 0 { default0 }
                    else if i == 3 { default1 }
                    else { mats[i - 1] };
                let mut o = mats[i];
                decode_scaling_list_4x4(r, &mut o, &jvt, &fb)?;
                mats[i] = o;
            }
        } else if present {
            skip_scaling_list(r)?;
        }
    }
    for i in 0..6 {
        out[i] = mats[i];
    }
    Ok(())
}

pub fn parse_pps(rbsp: &[u8], sps: &Sps) -> Result<Pps, &'static str> {
    let mut r = BitReader::new(rbsp);
    let id = r.get_ue()?;
    let sps_id = r.get_ue()?;
    if id >= 256 || sps_id >= 32 {
        return Err("PPS id out of range");
    }
    if sps_id as u8 != sps.id {
        return Err("PPS references an unavailable SPS");
    }
    let entropy_coding_mode = r.read_bit() != 0;
    let pic_order_present = r.read_bit() != 0;
    let num_slice_groups_minus1 = r.get_ue()?;
    if num_slice_groups_minus1 != 0 {
        return Err("slice groups unsupported");
    }
    let num_ref_idx_l0_default_minus1 = r.get_ue()?;
    let num_ref_idx_l1_default_minus1 = r.get_ue()?;
    let weighted_pred = r.read_bit() != 0;
    let weighted_bipred_idc = r.read_bits(2);
    let pic_init_qp = 26 + r.get_se()?;
    let _pic_init_qs = 26 + r.get_se()?;
    let chroma_qp_index_offset = r.get_se()?;
    let deblocking_filter_control_present = r.read_bit() != 0;
    let constrained_intra_pred = r.read_bit() != 0;
    let redundant_pic_cnt_present = r.read_bit() != 0;
    if r.overrun() {
        return Err("PPS overrun");
    }
    if pic_init_qp < 0 || pic_init_qp > 51 {
        return Err("PPS init QP out of range");
    }
    if entropy_coding_mode {
        return Err("CABAC unsupported");
    }
    if weighted_pred {
        return Err("weighted prediction unsupported");
    }
    let mut chroma_qp_index_offset_arr = [chroma_qp_index_offset, chroma_qp_index_offset];
    let mut transform_8x8_mode = false;
    let mut scaling_matrix4 = sps.scaling_matrix4;
    if r.more_rbsp_data() {
        transform_8x8_mode = r.read_bit() != 0;
        let pic_scaling_matrix_present = r.read_bit() != 0;
        if pic_scaling_matrix_present {
            let default0: [i32; 16] = DEFAULT_SCALING4[0].map(|v| v as i32);
            let default1: [i32; 16] = DEFAULT_SCALING4[1].map(|v| v as i32);
            let fallback0 = if sps.scaling_matrix_present { sps.scaling_matrix4[0] } else { default0 };
            let fallback1 = if sps.scaling_matrix_present { sps.scaling_matrix4[3] } else { default1 };
            let mut mats = scaling_matrix4;
            for i in 0..6 {
                let present = r.read_bit() != 0;
                if !present {
                    // keep copied SPS matrix for absent PPS list (matches FFmpeg PPS copy)
                    if i == 1 { mats[i] = mats[1]; }
                    continue;
                }
                let jvt = if i < 3 { default0 } else { default1 };
                let fb = if i == 0 { fallback0 }
                    else if i == 1 { fallback0 }
                    else if i == 2 { mats[1] }
                    else if i == 3 { fallback1 }
                    else if i == 4 { fallback1 }
                    else { mats[4] };
                let mut o = mats[i];
                decode_scaling_list_4x4(&mut r, &mut o, &jvt, &fb)?;
                mats[i] = o;
            }
            let extra_lists = if sps.chroma_format_idc == 3 { 6 } else { 2 };
            for _ in 0..extra_lists {
                if r.read_bit() != 0 {
                    skip_scaling_list(&mut r)?;
                }
            }
            scaling_matrix4 = mats;
        }
        let second = r.get_se()?;
        chroma_qp_index_offset_arr[1] = second;
        if r.overrun() {
            return Err("PPS extension overrun");
        }
    }
    if transform_8x8_mode {
        return Err("8x8 transform unsupported");
    }
    Ok(Pps {
        id: id as u8,
        sps_id: sps_id as u8,
        entropy_coding_mode,
        pic_order_present,
        num_ref_idx_l0_default_minus1,
        num_ref_idx_l1_default_minus1,
        weighted_pred,
        weighted_bipred_idc,
        pic_init_qp,
        chroma_qp_index_offset: chroma_qp_index_offset_arr,
        deblocking_filter_control_present,
        constrained_intra_pred,
        redundant_pic_cnt_present,
        transform_8x8_mode,
        scaling_matrix4,
    })
}
