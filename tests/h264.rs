extern crate alloc;

#[path = "../kernel/src/wallpaper/h264/mod.rs"]
mod h264;

use h264::mp4::{parse_mp4, split_avcc};
use h264::{Decoder, YuvFrame};

const MP4: &[u8] = include_bytes!("fixtures/baseline.mp4");
const YUV: &[u8] = include_bytes!("fixtures/baseline.yuv");
const MOTION_MP4: &[u8] = include_bytes!("fixtures/motion.mp4");
const MOTION_YUV: &[u8] = include_bytes!("fixtures/motion.yuv");

fn decode_fixture(mp4: &[u8], expected: &[u8], w: usize, h: usize, nframes: usize) {
    let v = parse_mp4(mp4).expect("parse mp4");
    let mut dec = Decoder::new();
    dec.push_parameter_sets(&v.sps, &v.pps)
        .expect("parameter sets");
    let mut frames = Vec::new();
    for (i, s) in v.samples.iter().enumerate() {
        let off = s.offset as usize;
        let sample = &mp4[off..off + s.size as usize];
        let before = frames.len();
        dec.decode_avcc(sample, v.length_size, &mut frames)
            .unwrap_or_else(|e| panic!("decode sample {i}: {e}"));
        if frames.len() != before + 1 {
            panic!("sample {i} produced {} frames", frames.len() - before);
        }
    }
    assert_eq!(frames.len(), nframes);
    let frame_size = w * h * 3 / 2;
    assert_eq!(expected.len(), frame_size * nframes);
    for (fi, f) in frames.iter().enumerate() {
        assert_eq!(f.width, w);
        assert_eq!(f.height, h);
        let raw = f.raw_yuv420p();
        let ref_frame = &expected[fi * frame_size..(fi + 1) * frame_size];
        if raw != ref_frame {
            let mut mism = 0usize;
            let mut first = None;
            for (j, (&a, &b)) in raw.iter().zip(ref_frame.iter()).enumerate() {
                if a != b {
                    mism += 1;
                    if first.is_none() {
                        first = Some((j, a, b));
                    }
                }
            }
            let (j, a, b) = first.unwrap();
            let ysize = w * h;
            let plane = if j < ysize {
                format!("Y[{j}]")
            } else if j < ysize + ysize / 4 {
                format!("U[{}]", j - ysize)
            } else {
                format!("V[{}]", j - ysize - ysize / 4)
            };
            panic!("frame {fi} mismatch: {mism} bytes, first at {plane}: got {a} expected {b}");
        }
    }
}

#[test]
fn baseline_mp4_boxes() {
    let v = parse_mp4(MP4).expect("parse mp4");
    assert_eq!(v.width, 96);
    assert_eq!(v.height, 64);
    assert_eq!(v.length_size, 4);
    assert_eq!(v.sps.len(), 1);
    assert_eq!(v.pps.len(), 1);
    assert_eq!(v.samples.len(), 8);
    assert_eq!(v.sps[0].len(), 22);
    assert_eq!(v.pps[0].len(), 5);
    for (i, s) in v.samples.iter().enumerate() {
        assert!(s.size > 0, "sample {i} empty");
        assert!(s.keyframe == (i % 4 == 0), "keyframe flags at {i}");
    }
}

#[test]
fn decodes_baseline_against_ffmpeg_reference() {
    decode_fixture(MP4, YUV, 96, 64, 8);
}

#[test]
fn decodes_motion_clip_with_p_partitions_and_deblocking() {
    decode_fixture(MOTION_MP4, MOTION_YUV, 64, 64, 10);
}

#[test]
fn yuv_to_rgb_and_bgra() {
    assert_eq!(YuvFrame::yuv_to_rgb(16, 128, 128), [0, 0, 0]);
    assert_eq!(YuvFrame::yuv_to_rgb(235, 128, 128), [255, 255, 255]);
    let rgb = YuvFrame::yuv_to_rgb(81, 90, 240);
    assert!(rgb[0] > 200 && rgb[1] < 80 && rgb[2] < 100);
    let f = YuvFrame::new(2, 2, vec![81, 81, 81, 81], vec![90], vec![240]);
    let rgb_buf = f.to_rgb();
    assert_eq!(rgb_buf.len(), 12);
    assert_eq!(&rgb_buf[0..3], &rgb);
    assert_eq!(&rgb_buf[3..6], &rgb);
    let bgra = f.to_bgra();
    assert_eq!(bgra.len(), 16);
    assert_eq!(&bgra[0..4], &[rgb[2], rgb[1], rgb[0], 255]);
}

#[test]
fn decoder_error_paths() {
    let mut dec = Decoder::new();
    let mut out = Vec::new();
    assert!(dec.decode_nal(&[], &mut out).is_err());
    assert!(dec.decode_nal(&[0x67], &mut out).is_err());
    let v = parse_mp4(MP4).unwrap();
    let s = &v.samples[1];
    let off = s.offset as usize;
    let sample = &MP4[off..off + s.size as usize];
    // A P slice before any SPS/PPS/IDR must fail, not panic.
    assert!(dec.decode_avcc(sample, v.length_size, &mut out).is_err());
    let nals = split_avcc(sample, v.length_size).unwrap();
    assert_eq!(nals.len(), 1);
    assert!(split_avcc(&[0, 0, 0], 4).is_err());
    let v = parse_mp4(&MP4[..MP4.len() - 1]).is_err() || parse_mp4(&MP4[..200]).is_err();
    assert!(v);
}
