//! Minimal ISO BMFF / MP4 reader for an AVC video track.

use alloc::vec;
use alloc::vec::Vec;

#[derive(Clone, Copy)]
pub struct Mp4Sample {
    pub offset: u64,
    pub size: u32,
    pub pts_ticks: u64,
    pub keyframe: bool,
}

#[derive(Clone)]
pub struct Mp4Video {
    pub width: u16,
    pub height: u16,
    pub timescale: u32,
    pub length_size: u8,
    pub sps: Vec<Vec<u8>>,
    pub pps: Vec<Vec<u8>>,
    pub samples: Vec<Mp4Sample>,
}

#[derive(Clone, Copy)]
struct BoxRef<'a> {
    typ: [u8; 4],
    payload: &'a [u8],
}

fn be16(b: &[u8], o: usize) -> Result<u16, &'static str> {
    if o + 2 > b.len() { return Err("MP4 truncated"); }
    Ok(u16::from_be_bytes([b[o], b[o + 1]]))
}

fn be32(b: &[u8], o: usize) -> Result<u32, &'static str> {
    if o + 4 > b.len() { return Err("MP4 truncated"); }
    Ok(u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]))
}

fn be64(b: &[u8], o: usize) -> Result<u64, &'static str> {
    if o + 8 > b.len() { return Err("MP4 truncated"); }
    Ok(u64::from_be_bytes([
        b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5], b[o + 6], b[o + 7],
    ]))
}

fn next_box<'a>(data: &'a [u8], pos: &mut usize) -> Result<Option<BoxRef<'a>>, &'static str> {
    if *pos >= data.len() {
        return Ok(None);
    }
    if data.len() - *pos < 8 {
        return Err("MP4 box header truncated");
    }
    let size32 = be32(data, *pos)?;
    let typ = [data[*pos + 4], data[*pos + 5], data[*pos + 6], data[*pos + 7]];
    let mut hdr = 8usize;
    let size = if size32 == 1 {
        if data.len() - *pos < 16 {
            return Err("MP4 large box header truncated");
        }
        hdr = 16;
        be64(data, *pos + 8)?
    } else if size32 == 0 {
        (data.len() - *pos) as u64
    } else {
        size32 as u64
    };
    if size < hdr as u64 {
        return Err("MP4 invalid box size");
    }
    let end = (*pos as u64).checked_add(size).ok_or("MP4 box size overflow")?;
    if end > data.len() as u64 {
        return Err("MP4 box exceeds file");
    }
    let payload = &data[*pos + hdr..end as usize];
    *pos = end as usize;
    Ok(Some(BoxRef { typ, payload }))
}

fn find_box<'a>(parent: &'a [u8], typ: [u8; 4]) -> Result<Option<BoxRef<'a>>, &'static str> {
    let mut pos = 0usize;
    while let Some(b) = next_box(parent, &mut pos)? {
        if b.typ == typ {
            return Ok(Some(b));
        }
    }
    Ok(None)
}

fn require_box<'a>(parent: &'a [u8], typ: &[u8; 4]) -> Result<BoxRef<'a>, &'static str> {
    find_box(parent, *typ)?.ok_or("MP4 required box missing")
}

fn parse_avcc(payload: &[u8]) -> Result<(u8, Vec<Vec<u8>>, Vec<Vec<u8>>), &'static str> {
    if payload.len() < 7 {
        return Err("avcC too short");
    }
    if payload[0] != 1 {
        return Err("unsupported avcC version");
    }
    let length_size = (payload[4] & 3) + 1;
    if length_size == 3 {
        return Err("invalid AVC length size");
    }
    let num_sps = (payload[5] & 0x1f) as usize;
    let mut pos = 6usize;
    let mut sps = Vec::new();
    for _ in 0..num_sps {
        if pos + 2 > payload.len() {
            return Err("avcC SPS length truncated");
        }
        let len = be16(payload, pos)? as usize;
        pos += 2;
        if pos + len > payload.len() {
            return Err("avcC SPS truncated");
        }
        sps.push(payload[pos..pos + len].to_vec());
        pos += len;
    }
    if pos >= payload.len() {
        return Err("avcC missing PPS count");
    }
    let num_pps = payload[pos] as usize;
    pos += 1;
    let mut pps = Vec::new();
    for _ in 0..num_pps {
        if pos + 2 > payload.len() {
            return Err("avcC PPS length truncated");
        }
        let len = be16(payload, pos)? as usize;
        pos += 2;
        if pos + len > payload.len() {
            return Err("avcC PPS truncated");
        }
        pps.push(payload[pos..pos + len].to_vec());
        pos += len;
    }
    Ok((length_size, sps, pps))
}

fn parse_stsd_avc1(payload: &[u8]) -> Result<(u16, u16, u8, Vec<Vec<u8>>, Vec<Vec<u8>>), &'static str> {
    if payload.len() < 8 {
        return Err("stsd too short");
    }
    let entry_count = be32(payload, 4)? as usize;
    let mut pos = 8usize;
    for _ in 0..entry_count {
        let Some(entry) = next_box(payload, &mut pos)? else {
            break;
        };
        if &entry.typ == b"avc1" || &entry.typ == b"avc3" {
            if entry.payload.len() < 78 {
                return Err("avc1 sample entry truncated");
            }
            let width = be16(entry.payload, 24)?;
            let height = be16(entry.payload, 26)?;
            let mut child_pos = 78usize;
            while let Some(child) = next_box(entry.payload, &mut child_pos)? {
                if &child.typ == b"avcC" {
                    let (length_size, sps, pps) = parse_avcc(child.payload)?;
                    if sps.is_empty() || pps.is_empty() {
                        return Err("avcC has no SPS/PPS");
                    }
                    return Ok((width, height, length_size, sps, pps));
                }
            }
            return Err("avc1 sample entry has no avcC");
        }
    }
    Err("no avc1 sample entry in stsd")
}

fn parse_stts(payload: &[u8]) -> Result<Vec<(u32, u32)>, &'static str> {
    if payload.len() < 8 {
        return Err("stts too short");
    }
    let count = be32(payload, 4)? as usize;
    if payload.len() < 8 + count * 8 {
        return Err("stts truncated");
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let sc = be32(payload, 8 + i * 8)?;
        let sd = be32(payload, 12 + i * 8)?;
        out.push((sc, sd));
    }
    Ok(out)
}

fn parse_stsc(payload: &[u8]) -> Result<Vec<(u32, u32, u32)>, &'static str> {
    if payload.len() < 8 {
        return Err("stsc too short");
    }
    let count = be32(payload, 4)? as usize;
    if payload.len() < 8 + count * 12 {
        return Err("stsc truncated");
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let fc = be32(payload, 8 + i * 12)?;
        let spc = be32(payload, 12 + i * 12)?;
        let sdi = be32(payload, 16 + i * 12)?;
        out.push((fc, spc, sdi));
    }
    Ok(out)
}

fn parse_stsz(payload: &[u8]) -> Result<(u32, Vec<u32>), &'static str> {
    if payload.len() < 12 {
        return Err("stsz too short");
    }
    let sample_size = be32(payload, 4)?;
    let count = be32(payload, 8)? as usize;
    let mut sizes = Vec::with_capacity(count);
    if sample_size == 0 {
        if payload.len() < 12 + count * 4 {
            return Err("stsz truncated");
        }
        for i in 0..count {
            sizes.push(be32(payload, 12 + i * 4)?);
        }
    } else {
        sizes.resize(count, sample_size);
    }
    Ok((sample_size, sizes))
}

fn parse_stco(payload: &[u8], is64: bool) -> Result<Vec<u64>, &'static str> {
    if payload.len() < 8 {
        return Err("stco too short");
    }
    let count = be32(payload, 4)? as usize;
    let mut out = Vec::with_capacity(count);
    if is64 {
        if payload.len() < 8 + count * 8 {
            return Err("co64 truncated");
        }
        for i in 0..count {
            out.push(be64(payload, 8 + i * 8)?);
        }
    } else {
        if payload.len() < 8 + count * 4 {
            return Err("stco truncated");
        }
        for i in 0..count {
            out.push(be32(payload, 8 + i * 4)? as u64);
        }
    }
    Ok(out)
}

fn parse_stss(payload: &[u8]) -> Result<Vec<u32>, &'static str> {
    if payload.len() < 8 {
        return Err("stss too short");
    }
    let count = be32(payload, 4)? as usize;
    if payload.len() < 8 + count * 4 {
        return Err("stss truncated");
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        out.push(be32(payload, 8 + i * 4)?);
    }
    Ok(out)
}

fn parse_video_trak(trak: &[u8]) -> Result<Option<Mp4Video>, &'static str> {
    // Check handler type first.
    let mdia = match find_box(trak, *b"mdia")? { Some(b) => b, None => return Ok(None) };
    let hdlr = match find_box(mdia.payload, *b"hdlr")? { Some(b) => b, None => return Ok(None) };
    if hdlr.payload.len() < 12 {
        return Err("hdlr too short");
    }
    if &hdlr.payload[8..12] != b"vide" {
        return Ok(None);
    }
    let tkhd = require_box(trak, b"tkhd")?;
    let _track_id = if !tkhd.payload.is_empty() && tkhd.payload[0] == 1 {
        if tkhd.payload.len() >= 24 { Some(be32(tkhd.payload, 20)?) } else { None }
    } else {
        if tkhd.payload.len() >= 16 { Some(be32(tkhd.payload, 12)?) } else { None }
    };
    let mdhd = require_box(mdia.payload, b"mdhd")?;
    if mdhd.payload.is_empty() {
        return Err("mdhd empty");
    }
    let timescale = if mdhd.payload[0] == 1 {
        if mdhd.payload.len() < 24 { return Err("mdhd truncated"); }
        be32(mdhd.payload, 20)?
    } else {
        if mdhd.payload.len() < 16 { return Err("mdhd truncated"); }
        be32(mdhd.payload, 12)?
    };
    if timescale == 0 {
        return Err("mdhd timescale zero");
    }
    let minf = require_box(mdia.payload, b"minf")?;
    let stbl = require_box(minf.payload, b"stbl")?;
    let stsd = require_box(stbl.payload, b"stsd")?;
    let (width, height, length_size, sps, pps) = parse_stsd_avc1(stsd.payload)?;
    let stts_box = require_box(stbl.payload, b"stts")?;
    let stts = parse_stts(stts_box.payload)?;
    let stsc_box = require_box(stbl.payload, b"stsc")?;
    let stsc = parse_stsc(stsc_box.payload)?;
    let stsz_box = require_box(stbl.payload, b"stsz")?;
    let (_, sizes) = parse_stsz(stsz_box.payload)?;
    let chunk_offsets = if let Some(co) = find_box(stbl.payload, *b"stco")? {
        parse_stco(co.payload, false)?
    } else if let Some(co) = find_box(stbl.payload, *b"co64")? {
        parse_stco(co.payload, true)?
    } else {
        return Err("stco/co64 missing");
    };
    let stss = if let Some(b) = find_box(stbl.payload, *b"stss")? {
        Some(parse_stss(b.payload)?)
    } else {
        None
    };

    let sample_count = sizes.len();
    if sample_count == 0 {
        return Err("MP4 has no samples");
    }
    // Build per-sample DTS ticks from stts.
    let mut dts_ticks = Vec::with_capacity(sample_count);
    let mut tick = 0u64;
    for &(cnt, delta) in &stts {
        for _ in 0..cnt {
            if dts_ticks.len() >= sample_count { break; }
            dts_ticks.push(tick);
            tick = tick.saturating_add(delta as u64);
        }
        if dts_ticks.len() >= sample_count { break; }
    }
    if dts_ticks.len() < sample_count {
        return Err("stts has fewer samples than stsz");
    }
    // Build sample offsets from chunks and stsc.
    let mut offsets = vec![0u64; sample_count];
    let mut sample_idx = 0usize;
    let num_chunks = chunk_offsets.len();
    if stsc.is_empty() {
        return Err("stsc empty");
    }
    let mut stsc_idx = 0usize;
    for chunk in 1..=num_chunks {
        while stsc_idx + 1 < stsc.len() && stsc[stsc_idx + 1].0 <= chunk as u32 {
            stsc_idx += 1;
        }
        let samples_per_chunk = stsc[stsc_idx].1 as usize;
        let mut off = chunk_offsets[chunk - 1];
        for _ in 0..samples_per_chunk {
            if sample_idx >= sample_count {
                break;
            }
            offsets[sample_idx] = off;
            let sz = sizes[sample_idx] as u64;
            off = off.checked_add(sz).ok_or("MP4 sample offset overflow")?;
            sample_idx += 1;
        }
    }
    if sample_idx < sample_count {
        return Err("chunks hold fewer samples than stsz");
    }
    // Use sync sample table for keyframe flag (or all samples if absent).
    let mut keyframes = Vec::with_capacity(sample_count);
    if let Some(ref list) = stss {
        let mut k = 0usize;
        for i in 1..=sample_count {
            while k < list.len() && (list[k] as usize) < i {
                k += 1;
            }
            keyframes.push(k < list.len() && list[k] as usize == i);
        }
    } else {
        keyframes.resize(sample_count, true);
    }
    let mut samples = Vec::with_capacity(sample_count);
    for i in 0..sample_count {
        samples.push(Mp4Sample {
            offset: offsets[i],
            size: sizes[i],
            pts_ticks: dts_ticks[i],
            keyframe: keyframes[i],
        });
    }
    // mvhd timescale could differ from mdhd; mdhd is used for media sample timing.
    Ok(Some(Mp4Video {
        width,
        height,
        timescale,
        length_size,
        sps,
        pps,
        samples,
    }))
}

pub fn parse_mp4(data: &[u8]) -> Result<Mp4Video, &'static str> {
    let mut pos = 0usize;
    while let Some(top) = next_box(data, &mut pos)? {
        if &top.typ == b"moov" {
            let mut mpos = 0usize;
            while let Some(child) = next_box(top.payload, &mut mpos)? {
                if &child.typ == b"trak" {
                    if let Some(video) = parse_video_trak(child.payload)? {
                        // Verify sample data bounds.
                        for s in &video.samples {
                            let end = s.offset.checked_add(s.size as u64).ok_or("MP4 sample overflow")?;
                            if end > data.len() as u64 {
                                return Err("MP4 sample exceeds file");
                            }
                        }
                        return Ok(video);
                    }
                }
            }
            return Err("MP4 has no video track");
        }
    }
    Err("MP4 moov box not found")
}

pub fn split_avcc<'a>(sample: &'a [u8], length_size: u8) -> Result<Vec<&'a [u8]>, &'static str> {
    if length_size < 1 || length_size > 4 {
        return Err("invalid AVC NAL length size");
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < sample.len() {
        if pos + length_size as usize > sample.len() {
            return Err("AVC NAL length truncated");
        }
        let mut len = 0usize;
        for _ in 0..length_size {
            len = (len << 8) | sample[pos] as usize;
            pos += 1;
        }
        if len == 0 {
            return Err("zero length AVC NAL");
        }
        if pos + len > sample.len() {
            return Err("AVC NAL exceeds sample");
        }
        out.push(&sample[pos..pos + len]);
        pos += len;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bbox(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(payload);
        out
    }

    fn fullbox(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(4 + body.len());
        payload.extend_from_slice(&[0, 0, 0, 0]);
        payload.extend_from_slice(body);
        bbox(typ, &payload)
    }

    fn build_mp4(use_co64: bool) -> Vec<u8> {
        let sps = vec![0x67, 0x42, 0xc0, 0x0a];
        let pps = vec![0x68, 0xce, 0x3c, 0x80];
        let mut avcc = vec![1, 0x42, 0xc0, 0x0a, 0xff, 0xe1];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&sps);
        avcc.push(1);
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(&pps);
        let mut avc1 = vec![0u8; 78];
        avc1[24..26].copy_from_slice(&64u16.to_be_bytes());
        avc1[26..28].copy_from_slice(&48u16.to_be_bytes());
        avc1.extend_from_slice(&bbox(b"avcC", &avcc));
        let mut stsd_body = Vec::new();
        stsd_body.extend_from_slice(&1u32.to_be_bytes());
        stsd_body.extend_from_slice(&bbox(b"avc1", &avc1));
        let stsd = fullbox(b"stsd", &stsd_body);

        let mut hdlr_body = vec![0u8; 12];
        hdlr_body[4..8].copy_from_slice(b"vide");
        let hdlr = fullbox(b"hdlr", &hdlr_body);
        let tkhd = fullbox(b"tkhd", &vec![0u8; 84]);
        let mut mdhd_body = vec![0u8; 20];
        mdhd_body[8..12].copy_from_slice(&10u32.to_be_bytes());
        let mdhd = fullbox(b"mdhd", &mdhd_body);

        let mut stts_body = Vec::new();
        stts_body.extend_from_slice(&2u32.to_be_bytes());
        stts_body.extend_from_slice(&2u32.to_be_bytes());
        stts_body.extend_from_slice(&10u32.to_be_bytes());
        stts_body.extend_from_slice(&2u32.to_be_bytes());
        stts_body.extend_from_slice(&20u32.to_be_bytes());
        let stts = fullbox(b"stts", &stts_body);

        let mut stsc_body = Vec::new();
        stsc_body.extend_from_slice(&1u32.to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes());
        stsc_body.extend_from_slice(&2u32.to_be_bytes());
        stsc_body.extend_from_slice(&1u32.to_be_bytes());
        let stsc = fullbox(b"stsc", &stsc_body);

        let sizes = [5u32, 7, 3, 9];
        let mut stsz_body = Vec::new();
        stsz_body.extend_from_slice(&0u32.to_be_bytes());
        stsz_body.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
        for size in sizes {
            stsz_body.extend_from_slice(&size.to_be_bytes());
        }
        let stsz = fullbox(b"stsz", &stsz_body);

        let offsets = [4096u32, 4120];
        let chunk_box = if use_co64 {
            let mut body = Vec::new();
            body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
            for off in offsets {
                body.extend_from_slice(&(off as u64).to_be_bytes());
            }
            fullbox(b"co64", &body)
        } else {
            let mut body = Vec::new();
            body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
            for off in offsets {
                body.extend_from_slice(&off.to_be_bytes());
            }
            fullbox(b"stco", &body)
        };

        let mut stss_body = Vec::new();
        stss_body.extend_from_slice(&2u32.to_be_bytes());
        stss_body.extend_from_slice(&1u32.to_be_bytes());
        stss_body.extend_from_slice(&3u32.to_be_bytes());
        let stss = fullbox(b"stss", &stss_body);

        let mut stbl_payload = Vec::new();
        stbl_payload.extend_from_slice(&stsd);
        stbl_payload.extend_from_slice(&stts);
        stbl_payload.extend_from_slice(&stsc);
        stbl_payload.extend_from_slice(&stsz);
        stbl_payload.extend_from_slice(&chunk_box);
        stbl_payload.extend_from_slice(&stss);
        let stbl = bbox(b"stbl", &stbl_payload);
        let minf = bbox(b"minf", &stbl);
        let mut mdia_payload = Vec::new();
        mdia_payload.extend_from_slice(&mdhd);
        mdia_payload.extend_from_slice(&hdlr);
        mdia_payload.extend_from_slice(&minf);
        let mdia = bbox(b"mdia", &mdia_payload);
        let mut trak_payload = Vec::new();
        trak_payload.extend_from_slice(&tkhd);
        trak_payload.extend_from_slice(&mdia);
        let trak = bbox(b"trak", &trak_payload);
        let moov = bbox(b"moov", &trak);
        let ftyp = bbox(b"ftyp", b"isom\0\0\0\0isom");
        let mut out = Vec::new();
        out.extend_from_slice(&ftyp);
        out.extend_from_slice(&moov);
        out.resize(out.len() + 5000, 0);
        out
    }

    fn check(built: &[u8], use_co64: bool) {
        let v = parse_mp4(built).expect("parse synthetic mp4");
        assert_eq!(v.width, 64);
        assert_eq!(v.height, 48);
        assert_eq!(v.length_size, 4);
        assert_eq!(v.timescale, 10);
        assert_eq!(v.sps, vec![vec![0x67, 0x42, 0xc0, 0x0a]]);
        assert_eq!(v.pps, vec![vec![0x68, 0xce, 0x3c, 0x80]]);
        assert_eq!(v.samples.len(), 4);
        let sizes = [5u32, 7, 3, 9];
        let offsets = [4096u64, 4101, 4120, 4123];
        let pts = [0u64, 10, 20, 40];
        let keys = [true, false, true, false];
        for i in 0..4 {
            assert_eq!(v.samples[i].offset, offsets[i], "offset {use_co64} {i}");
            assert_eq!(v.samples[i].size, sizes[i]);
            assert_eq!(v.samples[i].pts_ticks, pts[i]);
            assert_eq!(v.samples[i].keyframe, keys[i]);
        }
    }

    #[test]
    fn stco_and_co64_chunk_offsets() {
        check(&build_mp4(false), false);
        check(&build_mp4(true), true);
    }

    #[test]
    fn extended_size_box_header_is_skipped() {
        let mut data = Vec::new();
        data.extend_from_slice(&1u32.to_be_bytes());
        data.extend_from_slice(b"free");
        data.extend_from_slice(&20u64.to_be_bytes());
        data.extend_from_slice(&[0u8; 4]);
        data.extend_from_slice(&build_mp4(false));
        let v = parse_mp4(&data).expect("extended size box");
        assert_eq!(v.width, 64);
    }

    #[test]
    fn malformed_mp4_errors() {
        assert!(parse_mp4(&[]).is_err());
        assert!(parse_mp4(&[0, 0, 0, 8, b'f', b'r']).is_err());
        let full = build_mp4(false);
        assert!(parse_mp4(&full[..100]).is_err());
        let mut bad = vec![0u8; 8];
        bad[0..4].copy_from_slice(&8u32.to_be_bytes());
        bad[4..8].copy_from_slice(b"free");
        assert!(parse_mp4(&bad).is_err());
    }

    #[test]
    fn avcc_length_prefix_split() {
        let sample = [0, 0, 0, 3, 0x65, 1, 2, 0, 0, 0, 2, 0x41, 9];
        let nals = split_avcc(&sample, 4).unwrap();
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0], &[0x65, 1, 2]);
        assert_eq!(nals[1], &[0x41, 9]);
        assert!(split_avcc(&[0, 0, 0, 0], 4).is_err());
        assert!(split_avcc(&[0, 0, 0], 4).is_err());
    }
}
