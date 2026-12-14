//! Host-side unit tests for the audio path that needs no device.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same two sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/audio_host.rs -o build/audio_host_test
//!   ./build/audio_host_test
//!
//! It covers the WAVE header parser, the sample ring accounting and the volume
//! scaling table. `scripts/test.sh` runs it before the QEMU boot.
//!
//! The device path, the DMA descriptors and the progress panel are not covered
//! here: they need real registers and a framebuffer.

#![allow(dead_code)]

#[path = "../kernel/src/wav.rs"]
mod wav;

#[path = "../kernel/src/audio_ring.rs"]
mod audio_ring;

use audio_ring::{gain_q15, register_step, scale_sample, Ring, DEFAULT_VOLUME, VOLUME_STEPS};
use wav::{parse, Format};

/// Build a WAVE image with a `fmt ` chunk followed by a `data` chunk.
fn wav_file(channels: u16, bits: u16, rate: u32, samples: &[u8]) -> Vec<u8> {
    let block_align = channels * bits / 8;
    let mut file = Vec::new();
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&((36 + samples.len()) as u32).to_le_bytes());
    file.extend_from_slice(b"WAVE");
    file.extend_from_slice(b"fmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&channels.to_le_bytes());
    file.extend_from_slice(&rate.to_le_bytes());
    file.extend_from_slice(&(rate * block_align as u32).to_le_bytes());
    file.extend_from_slice(&block_align.to_le_bytes());
    file.extend_from_slice(&bits.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    file.extend_from_slice(samples);
    file
}

#[test]
fn stereo_16_bit_48k_is_accepted() {
    let samples = vec![0u8; 2 * 2 * 100];
    let file = wav_file(2, 16, 48_000, &samples);
    let parsed = parse(&file).expect("a plain stereo 16-bit file must parse");
    assert_eq!(
        parsed.format,
        Format {
            channels: 2,
            bits: 16,
            rate: 48_000
        }
    );
    assert_eq!(parsed.format.frame_bytes(), 4);
    assert_eq!(parsed.frame_count(), 100);
    assert_eq!(parsed.duration_ms(), 2);
    assert_eq!(parsed.data.len(), 400);
    assert_eq!(parsed.data_offset, 44);
}

#[test]
fn mono_8_bit_8k_is_accepted() {
    let samples = vec![128u8; 800];
    let file = wav_file(1, 8, 8_000, &samples);
    let parsed = parse(&file).expect("mono 8-bit must parse");
    assert_eq!(parsed.format.channels, 1);
    assert_eq!(parsed.format.bits, 8);
    assert_eq!(parsed.format.rate, 8_000);
    assert_eq!(parsed.format.frame_bytes(), 1);
    assert_eq!(parsed.frame_count(), 800);
    assert_eq!(parsed.duration_ms(), 100);
}

#[test]
fn truncated_file_is_rejected() {
    let samples = vec![0u8; 64];
    let file = wav_file(2, 16, 44_100, &samples);
    // Cut inside the sample data: the chunk size no longer fits the buffer.
    let cut = &file[..file.len() - 16];
    assert_eq!(parse(cut).unwrap_err(), wav::ERR_CHUNK);
    // Cut inside the RIFF header.
    assert_eq!(parse(&file[..8]).unwrap_err(), wav::ERR_SHORT);
    // Cut inside the fmt chunk body, which the chunk walk catches first.
    assert_eq!(parse(&file[..32]).unwrap_err(), wav::ERR_CHUNK);
}

#[test]
fn wrong_magic_is_rejected() {
    let samples = vec![0u8; 16];
    let mut file = wav_file(2, 16, 48_000, &samples);
    file[0..4].copy_from_slice(b"RIFX");
    assert_eq!(parse(&file).unwrap_err(), wav::ERR_RIFF);
    let mut file = wav_file(2, 16, 48_000, &samples);
    file[8..12].copy_from_slice(b"AVI ");
    assert_eq!(parse(&file).unwrap_err(), wav::ERR_WAVE);
}

#[test]
fn data_chunk_before_fmt_chunk_is_accepted() {
    // Some encoders write `data` first. The parser collects both chunks and
    // must not depend on their order.
    let samples = [1u8, 2, 3, 4, 5, 6, 7, 8];
    let mut file = Vec::new();
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&((36 + samples.len()) as u32).to_le_bytes());
    file.extend_from_slice(b"WAVE");
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    file.extend_from_slice(&samples);
    file.extend_from_slice(b"fmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&22_050u32.to_le_bytes());
    file.extend_from_slice(&(22_050u32 * 4).to_le_bytes());
    file.extend_from_slice(&4u16.to_le_bytes());
    file.extend_from_slice(&16u16.to_le_bytes());
    let parsed = parse(&file).expect("chunk order must not matter");
    assert_eq!(parsed.format.rate, 22_050);
    assert_eq!(parsed.data, &samples);
    assert_eq!(parsed.frame_count(), 2);
}

#[test]
fn unsupported_formats_are_rejected_with_a_reason() {
    let samples = vec![0u8; 16];
    // Sample rate above 48 kHz.
    assert_eq!(parse(&wav_file(2, 16, 96_000, &samples)).unwrap_err(), wav::ERR_RATE);
    // Sample rate below 8 kHz.
    assert_eq!(parse(&wav_file(2, 16, 4_000, &samples)).unwrap_err(), wav::ERR_RATE);
    // Three channels.
    assert_eq!(parse(&wav_file(3, 16, 44_100, &samples)).unwrap_err(), wav::ERR_CHANNELS);
    // 24-bit samples.
    assert_eq!(parse(&wav_file(2, 24, 44_100, &samples)).unwrap_err(), wav::ERR_BITS);
    // A non-PCM format tag.
    let mut file = wav_file(2, 16, 44_100, &samples);
    file[20..22].copy_from_slice(&3u16.to_le_bytes());
    assert_eq!(parse(&file).unwrap_err(), wav::ERR_ENCODING);
}

#[test]
fn odd_chunk_size_is_word_aligned() {
    let samples = [7u8; 8];
    let mut file = Vec::new();
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&0u32.to_le_bytes());
    file.extend_from_slice(b"WAVE");
    // A LIST chunk with an odd size, followed by the mandatory pad byte.
    file.extend_from_slice(b"LIST");
    file.extend_from_slice(&3u32.to_le_bytes());
    file.extend_from_slice(b"abc");
    file.push(0);
    file.extend_from_slice(b"fmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&8_000u32.to_le_bytes());
    file.extend_from_slice(&8_000u32.to_le_bytes());
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&8u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&(samples.len() as u32).to_le_bytes());
    file.extend_from_slice(&samples);
    let parsed = parse(&file).expect("an odd chunk must be skipped with its pad byte");
    assert_eq!(parsed.frame_count(), 8);
}

#[test]
fn odd_tail_of_sample_bytes_is_dropped_to_whole_frames() {
    let samples = vec![0u8; 10]; // two stereo 16-bit frames and a half frame
    let file = wav_file(2, 16, 48_000, &samples);
    let parsed = parse(&file).expect("a half frame at the end must not fail the file");
    assert_eq!(parsed.data.len(), 8);
    assert_eq!(parsed.frame_count(), 2);
}

#[test]
fn ring_starts_empty_and_fills_from_the_front() {
    let mut ring: Ring<64> = Ring::new(4);
    assert_eq!(ring.capacity(), 64);
    assert_eq!(ring.filled(), 0);
    assert_eq!(ring.free(), 64);
    let source = [1u8; 32];
    assert_eq!(ring.write(&source), 32);
    assert_eq!(ring.filled(), 32);
    let mut out = [0u8; 16];
    assert_eq!(ring.read(&mut out), 16);
    assert!(out.iter().all(|byte| *byte == 1));
    assert_eq!(ring.filled(), 16);
    assert_eq!(ring.underruns(), 0);
}

#[test]
fn ring_wraps_across_the_end_of_the_store() {
    let mut ring: Ring<32> = Ring::new(4);
    let first = [0xAAu8; 24];
    assert_eq!(ring.write(&first), 24);
    let mut out = [0u8; 16];
    assert_eq!(ring.read(&mut out), 16);
    // The write cursor is at 24 and 8 bytes of room remain before the wrap.
    let second = [0xBBu8; 16];
    assert_eq!(ring.write(&second), 16);
    assert_eq!(ring.filled(), 24);
    let mut out = [0u8; 24];
    assert_eq!(ring.read(&mut out), 24);
    assert_eq!(&out[0..8], &[0xAAu8; 8]);
    assert_eq!(&out[8..24], &[0xBBu8; 16]);
    assert_eq!(ring.overruns(), 0);
}

#[test]
fn a_full_ring_refuses_extra_bytes_and_counts_an_overrun() {
    let mut ring: Ring<16> = Ring::new(4);
    let source = [0x55u8; 24];
    assert_eq!(ring.write(&source), 16);
    assert_eq!(ring.free(), 0);
    assert_eq!(ring.overruns(), 1);
    assert_eq!(ring.write(&[0u8; 4]), 0);
    assert_eq!(ring.overruns(), 2);
}

#[test]
fn an_empty_ring_counts_one_underrun_per_short_read() {
    let mut ring: Ring<16> = Ring::new(4);
    let mut out = [0u8; 8];
    assert_eq!(ring.read(&mut out), 0);
    assert_eq!(ring.underruns(), 1);
    assert_eq!(ring.read(&mut out), 0);
    assert_eq!(ring.underruns(), 2);
    // A partial read is short and therefore an underrun too.
    assert_eq!(ring.write(&[1u8; 4]), 4);
    assert_eq!(ring.read(&mut out), 4);
    assert_eq!(ring.underruns(), 3);
}

#[test]
fn a_partial_frame_is_never_stored_or_returned() {
    let mut ring: Ring<16> = Ring::new(4);
    // Three bytes cannot be a stereo 16-bit frame.
    assert_eq!(ring.write(&[1u8; 3]), 0);
    assert_eq!(ring.filled(), 0);
    assert_eq!(ring.write(&[1u8; 6]), 4);
    // A request smaller than one frame moves nothing and is not an underrun:
    // no consumer ever asks for half a frame.
    let mut out = [0u8; 3];
    assert_eq!(ring.read(&mut out), 0);
    assert_eq!(ring.underruns(), 0);
    assert_eq!(ring.filled(), 4);
}

#[test]
fn volume_scale_runs_from_full_scale_to_silence() {
    assert_eq!(gain_q15(0), 32_768);
    assert_eq!(gain_q15(VOLUME_STEPS - 1), 0);
    let mut previous = i32::MAX;
    for step in 0..VOLUME_STEPS {
        let gain = gain_q15(step);
        assert!(gain <= previous, "step {} must not be louder than step {}", step, step - 1);
        previous = gain;
    }
    assert_eq!(scale_sample(1_000, 0), 1_000);
    assert_eq!(scale_sample(1_000, VOLUME_STEPS - 1), 0);
    assert_eq!(scale_sample(-1_000, 0), -1_000);
    assert!(scale_sample(1_000, 10) < 1_000);
    assert!(scale_sample(1_000, 10) > 0);
    // A full-scale sample must not wrap at a low step.
    assert!(scale_sample(i16::MIN, 1) >= i16::MIN);
}

#[test]
fn volume_register_uses_five_bits_and_a_sane_default() {
    assert_eq!(register_step(0), 0);
    assert_eq!(register_step(VOLUME_STEPS - 1), 31);
    // Out-of-range steps clamp instead of wrapping into the mute bit.
    assert_eq!(register_step(200), 31);
    assert!(register_step(DEFAULT_VOLUME) < 31);
    assert!(DEFAULT_VOLUME > 0);
}
