//! Host tests for the Intel HD Audio protocol, wave generator, LPIB refill
//! state machine and codec probing/mixer setup.
//!
//! The kernel modules are plain Rust with no device dependency here:
//!
//!   rustc --edition 2021 --test tests/audio.rs -o build/audio_test
//!   ./build/audio_test

#![allow(dead_code)]

#[path = "../kernel/src/audio/protocol.rs"]
mod protocol;
#[path = "../kernel/src/audio/wave.rs"]
mod wave;
#[path = "../kernel/src/audio/codec.rs"]
mod codec;
#[path = "../kernel/src/audio/wav.rs"]
mod wav;

use codec::{configure, OutputPath, Transport};
use protocol::*;
use wave::{
    frames_for_ms, peak, rms, Refill, ToneGenerator, FRAME_BYTES, FRAGMENTS, FRAGMENT_BYTES,
    FRAGMENT_FRAMES, RING_BYTES, SAMPLE_RATE,
};
use wav::{output_frames, parse as parse_wav, PcmSource, WavInfo};

// ---------------------------------------------------------------------------
// Protocol helpers

#[test]
fn hda_command_encodes_four_bit_and_twelve_bit_verbs() {
    // GET_PARAMETERS: cad 7, nid 0x12, verb 0xf00, parameter 0x04.
    let get = hda_command(7, 0x12, VERB_GET_PARAMETERS, PARAM_NODE_COUNT as u16);
    assert_eq!(get, (7 << 28) | (0x12 << 20) | (0xF00 << 8) | 0x04);
    assert_eq!((get >> 28) & 0xF, 7);
    assert_eq!((get >> 20) & 0x7F, 0x12);
    assert_eq!((get >> 8) & 0xFFF, 0xF00);
    assert_eq!(get & 0xFF, 0x04);

    // SET_STREAM_FORMAT: four-bit verb with a 16-bit payload.
    let format = hda_command(3, 0x10, VERB_SET_STREAM_FORMAT, FORMAT_48K_16_STEREO);
    assert_eq!(format, (3 << 28) | (0x10 << 20) | (0x200 << 8) | 0x0011);
    assert_eq!((format >> 8) & 0xF00, 0x200);
    assert_eq!(format & 0xFFFF, 0x0011);

    // SET_CHANNEL_STREAMID: twelve-bit verb with an 8-bit payload.
    let stream = hda_command(0, 2, VERB_SET_CHANNEL_STREAMID, channel_stream_id(1, 0));
    assert_eq!((stream >> 8) & 0xFFF, 0x706);
    assert_eq!(stream & 0xFF, 0x10);
    assert_eq!(channel_stream_id(1, 0), 0x10);
    assert_eq!(channel_stream_id(0xF, 0x3), 0xF3);
}

#[test]
fn stream_format_is_48k_16bit_stereo_linear_pcm() {
    assert_eq!(FORMAT_48K_16_STEREO, 0x0011);
    assert_eq!(FORMAT_48K_16_STEREO & 0xF, 1, "two channels stored minus one");
    assert_eq!((FORMAT_48K_16_STEREO >> 4) & 0x7, 1, "16-bit sample size");
    assert_eq!((FORMAT_48K_16_STEREO >> 8) & 0x7, 0, "no divider");
    assert_eq!((FORMAT_48K_16_STEREO >> 11) & 0x7, 0, "no multiplier");
    assert_eq!((FORMAT_48K_16_STEREO >> 14) & 0x1, 0, "48 kHz base");
    assert_eq!((FORMAT_48K_16_STEREO >> 15) & 0x1, 0, "linear PCM");
}

#[test]
fn stream_descriptor_layout_follows_gcap_counts() {
    // QEMU GCAP: 4 inputs, 4 outputs, no bidirectional streams, 64-bit DMA.
    let gcap = 0x4401;
    assert_eq!(stream_counts(gcap), (4, 4));
    assert_eq!(output_stream_offset(gcap, 0), Some(0x80 + 4 * 0x20));
    assert_eq!(output_stream_offset(gcap, 3), Some(0x80 + 7 * 0x20));
    assert_eq!(output_stream_offset(gcap, 4), None);

    // Inputs come first, so two inputs and three outputs starts at 0xc0.
    let other = (3 << 12) | (2 << 8) | (1 << 3);
    assert_eq!(stream_counts(other), (2, 3));
    assert_eq!(output_stream_offset(other, 0), Some(0x80 + 2 * 0x20));
    assert_eq!(output_stream_offset(other, 2), Some(0x80 + 4 * 0x20));
    assert_eq!(output_stream_offset(other, 3), None);
    assert_eq!(output_stream_offset(0, 0), None);
}

#[test]
fn command_ring_sizes_and_pointer_masks() {
    assert_eq!(ring_entries(0), 2);
    assert_eq!(ring_entries(1), 16);
    assert_eq!(ring_entries(2), 256);
    assert_eq!(ring_entries(3), 2);
    assert_eq!(ring_pointer_mask(2), 0x01);
    assert_eq!(ring_pointer_mask(16), 0x0F);
    assert_eq!(ring_pointer_mask(256), 0xFF);
    assert_eq!(ring_size_select(0x42), 2);
    assert_eq!(ring_size_select(0x22), 1);
    assert_eq!(ring_size_select(0x02), 0);
    assert_eq!(ring_size_select(0x00), 0);
    assert_eq!(stream_control(1), 1 << 20);
    assert_eq!(stream_control(1) & SD_CTL_RUN, 0);
}

#[test]
fn bdl_entry_round_trip_keeps_full_64bit_address() {
    let mut entry = [0u8; BDL_ENTRY_BYTES];
    let address = 0x0000_0001_2345_6000u64;
    build_bdl_entry(&mut entry, address, FRAGMENT_BYTES as u32, BDL_FLAG_IOC);
    assert_eq!(entry.len(), 16);
    assert_eq!(bdl_address(&entry), address);
    assert_eq!(bdl_bytes(&entry), 4096);
    assert_eq!(bdl_flags(&entry), 1);
    // Little-endian layout checked byte by byte.
    assert_eq!(&entry[0..4], &[0x00, 0x60, 0x45, 0x23]);
    assert_eq!(&entry[4..8], &[0x01, 0x00, 0x00, 0x00]);
    assert_eq!(&entry[8..12], &[0x00, 0x10, 0x00, 0x00]);
    assert_eq!(&entry[12..16], &[0x01, 0x00, 0x00, 0x00]);

    build_bdl_entry(&mut entry, 0xDEAD_BEEF_0000_1000, 4096, 0);
    assert_eq!(bdl_address(&entry), 0xDEAD_BEEF_0000_1000);
    assert_eq!(bdl_flags(&entry), 0);
}

#[test]
fn node_and_codec_parameter_helpers() {
    assert_eq!(node_range(0x0001_0001), (1, 1));
    assert_eq!(node_range(0x0002_0004), (2, 4));
    assert_eq!(response_codec(0x0000_0003), 3);
    assert!(!response_unsolicited(3));
    assert!(response_unsolicited(0x13));
    assert_eq!(widget_type((WIDGET_AUDIO_OUT as u32) << WCAP_TYPE_SHIFT), 0);
    assert_eq!(widget_type((WIDGET_PIN as u32) << WCAP_TYPE_SHIFT), WIDGET_PIN);
    assert_eq!(pin_device((2 << 20) | (3 << 30)), 2);
    assert_eq!(pin_connectivity((0 << 20) | (3 << 30)), 3);
    assert_eq!(widget_type(0), WIDGET_AUDIO_OUT);
    assert_eq!(amp_payload(66, true, false, 0, true, true, false), 0xB042);
    assert_eq!(amp_payload(0x7F, false, true, 3, true, true, true), 0x73FF);
}

#[test]
fn amp_caps_choose_a_sane_unmuted_gain() {
    // QEMU caps: mute, offset 74, 74 steps, 3 quarter-dB per step.
    let raw = 0x8003_4A4A;
    let caps = amp_caps(raw);
    assert_eq!(caps.offset, 74);
    assert_eq!(caps.steps, 74);
    assert_eq!(caps.step_size, 3);
    assert!(caps.mute);
    // 6 dB below 0 dB: 24 quarter-dB units / 3 = 8 steps.
    assert_eq!(sane_gain(raw), 66);

    // With fewer steps the 0 dB point is clamped to the step count.
    let limited = amp_caps(10 << 16 | 4 << 8 | 20);
    let limited_gain = sane_gain(10 << 16 | 4 << 8 | 20);
    assert_eq!(limited.steps, 4);
    assert_eq!(limited.offset, 20);
    assert_eq!(limited_gain, 1);

    // A zero step size cannot attenuate past the ceiling.
    assert_eq!(sane_gain(0x0000_4040), 64);
    assert_eq!(sane_gain(0), 0);

    let payload = amp_payload(sane_gain(raw), true, false, 0, true, true, false);
    assert_eq!(payload & 0x7F, 66);
    assert_eq!(payload & AMP_SET_OUTPUT, AMP_SET_OUTPUT);
    assert_eq!(payload & AMP_SET_INPUT, 0);
    assert_eq!(payload & AMP_MUTE, 0);
    assert_eq!(payload & (AMP_SET_LEFT | AMP_SET_RIGHT), AMP_SET_LEFT | AMP_SET_RIGHT);
}

#[test]
fn output_pin_ranking_prefers_speaker_then_headphone_then_line_out() {
    let pin_caps = PINCAP_OUT;
    let speaker = (1 << 20) | (0 << 30);
    let headphone = (2 << 20) | (0 << 30);
    let line_out = (0 << 20) | (0 << 30);
    let fixed_speaker = (1 << 20) | (2 << 30);
    let none = (1 << 20) | (1 << 30);

    assert_eq!(output_pin_rank(1 << 20, pin_caps, speaker), Some(0));
    assert_eq!(output_pin_rank(1 << 20, pin_caps, headphone), Some(1));
    assert_eq!(output_pin_rank(1 << 20, pin_caps, line_out), Some(2));
    assert_eq!(output_pin_rank(1 << 20, pin_caps, fixed_speaker), Some(0));
    assert_eq!(output_pin_rank(1 << 20, pin_caps, none), None);
    assert_eq!(output_pin_rank(1 << 20, PINCAP_IN, speaker), None);
    assert_eq!(output_pin_rank(1 << 20 | WCAP_DIGITAL, pin_caps, speaker), None);
    assert_eq!(output_pin_rank(1 << 20, pin_caps | PINCAP_HDMI, speaker), None);
    assert_eq!(output_pin_rank(1 << 20, pin_caps | PINCAP_DP, speaker), None);
    assert_eq!(output_pin_rank(1 << 20, pin_caps, (4 << 20) | (0 << 30)), None);

    assert_eq!(pin_control(speaker, pin_caps), PINCTL_OUT_EN);
    assert_eq!(pin_control(headphone, pin_caps | PINCAP_HP_DRV), PINCTL_OUT_EN | PINCTL_HP_EN);
    assert_eq!(pin_device_name(JACK_SPEAKER), "speaker");
    assert_eq!(pin_device_name(JACK_HP_OUT), "headphone");
    assert_eq!(pin_device_name(JACK_LINE_OUT), "line-out");
}

#[test]
fn connection_list_info_and_short_long_ranges() {
    assert_eq!(connection_list_info(0x03), (3, false));
    assert_eq!(connection_list_info(0x81), (1, true));
    assert_eq!(connection_list_info(0x7F), (127, false));

    let mut out = [0u8; 32];
    let mut count = 0usize;
    let mut previous = 0u8;
    let short = 0x0403_0201u32; // NIDs 1, 2, 3, 4
    decode_connections(short, false, &mut out, &mut count, &mut previous);
    assert_eq!(&out[..count], &[1, 2, 3, 4]);
    assert_eq!(previous, 4);

    count = 0;
    previous = 0;
    let range = 0x04u32 | 0x80; // first entry has range bit: 1..=4
    decode_connections(range, false, &mut out, &mut count, &mut previous);
    assert_eq!(&out[..count], &[1, 2, 3, 4]);

    count = 0;
    previous = 0;
    let long = 0x0012_000Au32; // two 16-bit NIDs: 0x0a, 0x12
    decode_connections(long, true, &mut out, &mut count, &mut previous);
    assert_eq!(&out[..count], &[0x0A, 0x12]);
    assert_eq!(previous, 0x12);
}

// ---------------------------------------------------------------------------
// Wave generator, RMS/peak and refill

fn sample(bytes: &[u8], frame: usize, channel: usize) -> i16 {
    let offset = frame * FRAME_BYTES + channel * 2;
    i16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[test]
fn frame_count_converts_milliseconds_at_48_khz() {
    assert_eq!(frames_for_ms(1), 48);
    assert_eq!(frames_for_ms(120), 5_760);
    assert_eq!(frames_for_ms(300), 14_400);
    assert_eq!(frames_for_ms(10_000), 480_000);
}

#[test]
fn sine_generator_fills_stereo_frames_at_sane_amplitude() {
    let mut ring = [0u8; RING_BYTES];
    let mut generator = ToneGenerator::new(440, 4096);
    for fragment in 0..FRAGMENTS {
        assert_eq!(generator.fill_fragment(&mut ring, fragment), FRAGMENT_FRAMES);
    }
    assert_eq!(generator.generated_frames(), 4096);
    let mut same_channels = true;
    let mut non_zero = 0usize;
    for frame in 0..4096 {
        let left = sample(&ring, frame, 0);
        let right = sample(&ring, frame, 1);
        same_channels &= left == right;
        if left != 0 {
            non_zero += 1;
        }
    }
    assert!(same_channels, "stereo channels carry the same sample");
    assert!(non_zero > 3900, "the sine is not silent");
    let top = peak(&ring);
    assert!(top > 12_000 && top <= 12_288, "peak {}", top);
    let level = rms(&ring);
    assert!(level > 8_500 && level < 8_800, "rms {}", level);
}

#[test]
fn sine_frequency_matches_requested_hz_across_fragments() {
    let mut ring = [0u8; RING_BYTES];
    let mut generator = ToneGenerator::new(440, 40960);
    let mut samples = Vec::with_capacity(40960);
    // 10 rings of 4 fragments = 40960 frames = 0.8533 s.
    for _ in 0..10 {
        for fragment in 0..FRAGMENTS {
            generator.fill_fragment(&mut ring, fragment);
        }
        for frame in 0..(FRAGMENTS * FRAGMENT_FRAMES) {
            samples.push(sample(&ring, frame, 0));
        }
    }
    let mut rising = 0usize;
    let mut previous = samples[0];
    for &current in &samples[1..] {
        if previous <= 0 && current > 0 {
            rising += 1;
        }
        previous = current;
    }
    // The first rising edge is the start sample; the remaining edges are cycles.
    let cycles = (rising.saturating_sub(1)) as u64;
    let measured_hz = cycles * SAMPLE_RATE as u64 / samples.len() as u64;
    assert!(
        measured_hz >= 436 && measured_hz <= 444,
        "measured {} Hz from {} rising edges over {} frames",
        measured_hz,
        rising,
        samples.len()
    );
}

#[test]
fn sine_phase_stays_continuous_at_fragment_boundaries() {
    let mut ring = [0u8; RING_BYTES];
    let mut generator = ToneGenerator::new(440, 4096);
    for fragment in 0..FRAGMENTS {
        generator.fill_fragment(&mut ring, fragment);
    }
    let mut max_step = 0i32;
    let mut previous = sample(&ring, 0, 0) as i32;
    for frame in 1..4096 {
        let current = sample(&ring, frame, 0) as i32;
        let delta = (current - previous).abs();
        if delta > max_step {
            max_step = delta;
        }
        previous = current;
    }
    // Highest slope for 440 Hz at this amplitude is about 705 per frame; a
    // phase reset at a fragment boundary would jump by far more.
    assert!(max_step < 800, "largest sample step {}", max_step);
    for boundary in [1024usize, 2048, 3072] {
        let before = sample(&ring, boundary - 1, 0) as i32;
        let after = sample(&ring, boundary, 0) as i32;
        assert!((after - before).abs() < 800, "jump at boundary {}", boundary);
        let before_ch = sample(&ring, boundary - 1, 1) as i32;
        let after_ch = sample(&ring, boundary, 1) as i32;
        assert_eq!(before, before_ch);
        assert_eq!(after, after_ch);
    }
}

#[test]
fn generator_writes_silence_after_the_requested_frames() {
    let mut ring = [0u8; RING_BYTES];
    let mut generator = ToneGenerator::new(440, 100);
    generator.fill_fragment(&mut ring, 0);
    assert_eq!(generator.generated_frames(), FRAGMENT_FRAMES as u64);
    let mut tone_peak = 0i16;
    for frame in 0..100 {
        let value = sample(&ring, frame, 0);
        if value.abs() > tone_peak {
            tone_peak = value.abs();
        }
        assert_eq!(value, sample(&ring, frame, 1));
    }
    assert!(tone_peak > 10_000, "the first frames carry the tone");
    for frame in 100..FRAGMENT_FRAMES {
        assert_eq!(sample(&ring, frame, 0), 0, "frame {} left silent", frame);
        assert_eq!(sample(&ring, frame, 1), 0);
    }
    // Frames outside total_frames still count as generated.
    assert_eq!(generator.total_frames(), 100);
}

#[test]
fn peak_and_rms_helpers_measure_known_buffers() {
    assert_eq!(peak(&[]), 0);
    assert_eq!(rms(&[]), 0);
    let stereo_1000 = [0xE8u8, 0x03, 0xE8, 0x03]; // +1000 on both channels
    assert_eq!(peak(&stereo_1000), 1000);
    assert_eq!(rms(&stereo_1000), 1000);
    let full = i16::MAX.to_le_bytes();
    let full_stereo = [full[0], full[1], full[0], full[1]];
    assert_eq!(peak(&full_stereo), 32767);
    assert_eq!(rms(&full_stereo), 32767);
    let silent = [0u8; 64];
    assert_eq!(peak(&silent), 0);
    assert_eq!(rms(&silent), 0);
}

#[test]
fn refill_reports_completed_fragments_and_played_frames() {
    let mut refill = Refill::new();
    assert_eq!(refill.completed_fragments(), 0);
    assert_eq!(refill.played_frames(0), 0);
    assert_eq!(refill.observe(0).count, 0);

    let progress = refill.observe(FRAGMENT_BYTES as u32);
    assert_eq!(progress.count, 1);
    assert_eq!(progress.fragments[0], 0);
    assert_eq!(refill.completed_fragments(), 1);
    assert_eq!(refill.played_frames(FRAGMENT_BYTES as u32), FRAGMENT_FRAMES as u64);

    // Moving inside a fragment does not produce a refill, but counts frames.
    let inside = FRAGMENT_BYTES as u32 + 200;
    let progress = refill.observe(inside);
    assert_eq!(progress.count, 0);
    let expected = FRAGMENT_FRAMES as u64 + (200usize / FRAME_BYTES) as u64;
    assert_eq!(refill.played_frames(inside), expected);

    let progress = refill.observe((2 * FRAGMENT_BYTES) as u32);
    assert_eq!(progress.count, 1);
    assert_eq!(progress.fragments[0], 1);
    let progress = refill.observe((3 * FRAGMENT_BYTES) as u32);
    assert_eq!(progress.count, 1);
    assert_eq!(progress.fragments[0], 2);

    // Ring wrap: LPIB goes from the last fragment back to the first; the
    // fragment that finished is the last one, fragment 3.
    let progress = refill.observe(0);
    assert_eq!(progress.count, 1);
    assert_eq!(progress.fragments[0], 3);
    assert_eq!(refill.completed_fragments(), 4);
    assert_eq!(refill.played_frames(0), 4 * FRAGMENT_FRAMES as u64);
    assert_eq!(refill.last_active(), 0);

    // A poll gap that skips two boundaries queues both fragments in order.
    let progress = refill.observe((2 * FRAGMENT_BYTES) as u32);
    assert_eq!(progress.count, 2);
    assert_eq!(progress.fragments[0], 0);
    assert_eq!(progress.fragments[1], 1);
    assert_eq!(refill.completed_fragments(), 6);
    assert_eq!(refill.played_frames((2 * FRAGMENT_BYTES) as u32), 6 * FRAGMENT_FRAMES as u64);

    // An LPIB value beyond CBL is reduced modulo the ring size.
    let wrapped = (RING_BYTES as u32) + FRAGMENT_BYTES as u32 + 40;
    let mut wrapped_refill = Refill::new();
    let progress = wrapped_refill.observe(wrapped);
    assert_eq!(progress.count, 1);
    assert_eq!(progress.fragments[0], 0);
    assert_eq!(wrapped_refill.last_active(), 1);
    assert_eq!(
        wrapped_refill.played_frames(wrapped),
        FRAGMENT_FRAMES as u64 + (40usize / FRAME_BYTES) as u64
    );
}

#[test]
fn refill_keeps_a_long_tone_continuous_over_ring_wraps() {
    let total_frames = frames_for_ms(300);
    let total_bytes = total_frames as usize * FRAME_BYTES;

    // Expected linear stream: reuse fragment 0 of a scratch ring so the
    // generator walks its phase across 1024-frame blocks without DMA logic.
    let mut expected = Vec::with_capacity(total_bytes + FRAGMENT_BYTES);
    let mut scratch = vec![0u8; RING_BYTES];
    let mut expected_generator = ToneGenerator::new(440, total_frames);
    while expected.len() < total_bytes {
        expected_generator.fill_fragment(&mut scratch, 0);
        expected.extend_from_slice(&scratch[..FRAGMENT_BYTES]);
    }
    expected.truncate(total_bytes);

    // Simulated controller: 4-fragment ring, initial prefill, then poll LPIB
    // in steps smaller than a fragment and refill what just completed.
    let mut ring = vec![0u8; RING_BYTES];
    let mut generator = ToneGenerator::new(440, total_frames);
    for fragment in 0..FRAGMENTS {
        generator.fill_fragment(&mut ring, fragment);
    }
    let mut refill = Refill::new();
    let mut lpib = 0usize;
    let mut consumed = Vec::with_capacity(total_bytes);
    let step_frames = 172usize; // 688 bytes: not a fragment divisor
    while consumed.len() < total_bytes {
        let mut frame = 0usize;
        while frame < step_frames && consumed.len() < total_bytes {
            let position = lpib % RING_BYTES;
            consumed.extend_from_slice(&ring[position..position + FRAME_BYTES]);
            lpib = (lpib + FRAME_BYTES) % RING_BYTES;
            frame += 1;
        }
        let progress = refill.observe(lpib as u32);
        let mut index = 0usize;
        while index < progress.count {
            generator.fill_fragment(&mut ring, progress.fragments[index] as usize);
            index += 1;
        }
    }
    assert_eq!(consumed.len(), total_bytes);
    assert_eq!(consumed, expected, "refilled ring matches the linear sine stream");
    assert!(refill.completed_fragments() >= 14, "{} refills", refill.completed_fragments());
    assert!(refill.played_frames(lpib as u32) >= total_frames);
}

// ---------------------------------------------------------------------------
// Codec probing and mixer setup against a fake transport

#[derive(Clone)]
struct FakeNode {
    nid: u8,
    caps: u32,
    conns: Vec<u8>,
    long_conns: bool,
    pin_caps: u32,
    config: u32,
    amp_in: u32,
    amp_out: u32,
    function_type: u8,
    node_count: u32,
    format: u16,
    stream: u16,
    selected: u8,
    pin_control: u8,
    eapd: u16,
}

fn base_node(nid: u8) -> FakeNode {
    FakeNode {
        nid,
        caps: 0,
        conns: Vec::new(),
        long_conns: false,
        pin_caps: 0,
        config: 0,
        amp_in: 0,
        amp_out: 0,
        function_type: 0,
        node_count: 0,
        format: 0,
        stream: 0,
        selected: 0,
        pin_control: 0,
        eapd: 0,
    }
}

fn pack_nodes(start: u8, count: u8) -> u32 {
    ((start as u32) << 16) | count as u32
}

fn config_default(device: u8, connectivity: u8) -> u32 {
    ((connectivity as u32) << 30) | ((device as u32) << 20)
}

fn widget_node(
    nid: u8,
    kind: u8,
    extra_caps: u32,
    conns: Vec<u8>,
    long_conns: bool,
    amp_in: u32,
    amp_out: u32,
) -> FakeNode {
    let mut node = base_node(nid);
    node.caps = ((kind as u32) << WCAP_TYPE_SHIFT) | extra_caps;
    if !conns.is_empty() || kind == WIDGET_PIN || kind == WIDGET_MIXER || kind == WIDGET_SELECTOR {
        node.caps |= WCAP_CONN_LIST;
    }
    node.conns = conns;
    node.long_conns = long_conns;
    node.amp_in = amp_in;
    node.amp_out = amp_out;
    node
}

fn pin_node(
    nid: u8,
    device: u8,
    connectivity: u8,
    pin_caps: u32,
    extra_caps: u32,
    conns: Vec<u8>,
) -> FakeNode {
    let mut node = widget_node(nid, WIDGET_PIN, extra_caps, conns, false, 0, 0);
    node.pin_caps = pin_caps;
    node.config = config_default(device, connectivity);
    node
}

struct FakeCodec {
    cad: u8,
    nodes: Vec<FakeNode>,
    events: Vec<(u8, u8, u16, u16)>,
    wrong_format: bool,
    wrong_conv: bool,
}

impl FakeCodec {
    fn new(cad: u8, nodes: Vec<FakeNode>) -> Self {
        Self {
            cad,
            nodes,
            events: Vec::new(),
            wrong_format: false,
            wrong_conv: false,
        }
    }

    fn node(&self, nid: u8) -> Option<&FakeNode> {
        self.nodes.iter().find(|node| node.nid == nid)
    }

    fn node_mut(&mut self, nid: u8) -> Option<&mut FakeNode> {
        self.nodes.iter_mut().find(|node| node.nid == nid)
    }

    fn payloads(&self, nid: u8, verb: u16) -> Vec<u16> {
        self.events
            .iter()
            .filter(|event| event.1 == nid && event.2 == verb)
            .map(|event| event.3)
            .collect()
    }
}

impl Transport for FakeCodec {
    fn command(&mut self, cad: u8, nid: u8, verb: u16, payload: u16) -> Result<u32, &'static str> {
        if cad != self.cad {
            return Err("wrong codec address");
        }
        self.events.push((cad, nid, verb, payload));
        match verb {
            VERB_GET_PARAMETERS => {
                let Some(node) = self.node(nid) else {
                    return Ok(0);
                };
                let value = match payload as u8 {
                    PARAM_NODE_COUNT => node.node_count,
                    PARAM_FUNCTION_TYPE => node.function_type as u32,
                    PARAM_AUDIO_WIDGET_CAP => node.caps,
                    PARAM_PIN_CAP => node.pin_caps,
                    PARAM_CONNLIST_LEN => {
                        (node.conns.len() as u32 & 0x7F) | if node.long_conns { 0x80 } else { 0 }
                    }
                    PARAM_AMP_IN_CAP => node.amp_in,
                    PARAM_AMP_OUT_CAP => node.amp_out,
                    PARAM_VENDOR_ID => 0x1AF4_0012,
                    _ => 0,
                };
                Ok(value)
            }
            VERB_GET_CONFIG_DEFAULT => Ok(self.node(nid).map(|node| node.config).unwrap_or(0)),
            VERB_GET_CONNECT_LIST => {
                let Some(node) = self.node(nid) else {
                    return Ok(0);
                };
                let mut response = 0u32;
                if node.long_conns {
                    for slot in 0..2 {
                        let index = payload as usize + slot;
                        if index < node.conns.len() {
                            response |= (node.conns[index] as u32 & 0x7FFF) << (slot * 16);
                        }
                    }
                } else {
                    for slot in 0..4 {
                        let index = payload as usize + slot;
                        if index < node.conns.len() {
                            response |= (node.conns[index] as u32) << (slot * 8);
                        }
                    }
                }
                Ok(response)
            }
            VERB_SET_POWER_STATE => Ok(0),
            VERB_SET_CONNECT_SEL => {
                if let Some(node) = self.node_mut(nid) {
                    node.selected = payload as u8;
                }
                Ok(0)
            }
            VERB_SET_PIN_WIDGET_CONTROL => {
                if let Some(node) = self.node_mut(nid) {
                    node.pin_control = payload as u8;
                }
                Ok(0)
            }
            VERB_SET_EAPD_BTLENABLE => {
                if let Some(node) = self.node_mut(nid) {
                    node.eapd = payload;
                }
                Ok(0)
            }
            VERB_SET_AMP_GAIN_MUTE => Ok(0),
            VERB_SET_STREAM_FORMAT => {
                if let Some(node) = self.node_mut(nid) {
                    node.format = payload;
                }
                Ok(0)
            }
            VERB_SET_CHANNEL_STREAMID => {
                if let Some(node) = self.node_mut(nid) {
                    node.stream = payload;
                }
                Ok(0)
            }
            VERB_GET_STREAM_FORMAT => {
                if self.wrong_format {
                    return Ok(0x1234);
                }
                Ok(self.node(nid).map(|node| node.format as u32).unwrap_or(0))
            }
            VERB_GET_CONV => {
                if self.wrong_conv {
                    return Ok(0);
                }
                Ok(self.node(nid).map(|node| node.stream as u32).unwrap_or(0))
            }
            _ => Ok(0),
        }
    }
}

fn rich_codec(cad: u8) -> FakeCodec {
    let mut nodes = Vec::new();
    let mut root = base_node(0);
    root.node_count = pack_nodes(4, 2);
    nodes.push(root);

    // Node 4 is a non-audio function group; the audio function is node 5.
    let mut vendor_function = base_node(4);
    vendor_function.function_type = 0x02;
    nodes.push(vendor_function);
    let mut audio_function = base_node(5);
    audio_function.function_type = GROUP_AUDIO_FUNCTION;
    audio_function.node_count = pack_nodes(0x10, 0x0E);
    nodes.push(audio_function);

    let amp = 0x8003_4A4A;
    // Two converters; the speaker path uses converter 0x12, not 0x10.
    let mut spare_dac = widget_node(
        0x10,
        WIDGET_AUDIO_OUT,
        WCAP_OUT_AMP,
        Vec::new(),
        false,
        0,
        amp,
    );
    spare_dac.format = 0x0011;
    nodes.push(spare_dac);
    let mut speaker_dac = widget_node(
        0x12,
        WIDGET_AUDIO_OUT,
        WCAP_OUT_AMP,
        Vec::new(),
        false,
        0,
        amp,
    );
    speaker_dac.format = 0x0011;
    nodes.push(speaker_dac);

    // Selector with six inputs; the converter sits at connection index 5,
    // which forces a second GET_CONNECT_LIST chunk at offset 4.
    nodes.push(widget_node(
        0x11,
        WIDGET_SELECTOR,
        0,
        vec![0x30, 0x31, 0x32, 0x33, 0x34, 0x12],
        false,
        0,
        0,
    ));
    // Mixer with input and output amplifiers, connected to the selector.
    nodes.push(widget_node(
        0x13,
        WIDGET_MIXER,
        WCAP_IN_AMP | WCAP_OUT_AMP,
        vec![0x11],
        false,
        0x8004_3232,
        0x8004_3232,
    ));

    // Speaker with EAPD, headphone, digital speaker and line-out. Ranked order
    // must select the speaker pin 0x1a and its path through mixer and selector.
    nodes.push(pin_node(
        0x1A,
        JACK_SPEAKER,
        0,
        PINCAP_OUT | PINCAP_EAPD,
        0,
        vec![0x13],
    ));
    nodes.push(pin_node(
        0x1B,
        JACK_HP_OUT,
        0,
        PINCAP_OUT | PINCAP_HP_DRV,
        0,
        vec![0x10],
    ));
    nodes.push(pin_node(
        0x1C,
        JACK_SPEAKER,
        0,
        PINCAP_OUT | PINCAP_HDMI,
        WCAP_DIGITAL,
        vec![0x12],
    ));
    nodes.push(pin_node(
        0x1D,
        JACK_LINE_OUT,
        0,
        PINCAP_OUT,
        0,
        vec![0x12],
    ));
    FakeCodec::new(cad, nodes)
}

fn simple_codec(cad: u8, device: u8, pin_caps: u32, connectivity: u8, long_form: bool) -> FakeCodec {
    let mut nodes = Vec::new();
    let mut root = base_node(0);
    root.node_count = pack_nodes(1, 1);
    nodes.push(root);
    let mut audio_function = base_node(1);
    audio_function.function_type = GROUP_AUDIO_FUNCTION;
    audio_function.node_count = pack_nodes(2, 2);
    nodes.push(audio_function);
    let amp = 0x8003_4A4A;
    nodes.push(widget_node(
        2,
        WIDGET_AUDIO_OUT,
        WCAP_OUT_AMP,
        Vec::new(),
        false,
        0,
        amp,
    ));
    let mut pin = widget_node(3, WIDGET_PIN, 0, vec![2], long_form, 0, 0);
    pin.pin_caps = pin_caps;
    pin.config = config_default(device, connectivity);
    nodes.push(pin);
    FakeCodec::new(cad, nodes)
}

#[test]
fn codec_probe_uses_nonzero_cad_and_nondefault_widgets() {
    let mut fake = rich_codec(7);
    let path: OutputPath = configure(&mut fake, 7).expect("rich codec has a speaker path");
    assert_eq!(path.codec_address, 7);
    assert_eq!(path.function_nid, 5);
    assert_eq!(path.dac_nid, 0x12);
    assert_eq!(path.pin_nid, 0x1A);
    assert_eq!(path.pin_name, "speaker");
    assert_eq!(path.gain, 66);
    assert_eq!(path.path_len, 4);
    assert_eq!(&path.path[..4], &[0x12, 0x11, 0x13, 0x1A]);

    // The selector chose connection index 5 (the second chunk).
    assert_eq!(fake.payloads(0x11, VERB_SET_CONNECT_SEL), vec![5]);
    let listed = fake.payloads(0x11, VERB_GET_CONNECT_LIST);
    assert!(listed.contains(&0), "first connection chunk requested");
    assert!(listed.contains(&4), "second connection chunk requested");
    // Mixer selected its only input.
    assert_eq!(fake.payloads(0x13, VERB_SET_CONNECT_SEL), vec![0]);
    // Pin control and EAPD.
    assert_eq!(fake.payloads(0x1A, VERB_SET_PIN_WIDGET_CONTROL), vec![PINCTL_OUT_EN as u16]);
    assert_eq!(fake.payloads(0x1A, VERB_SET_EAPD_BTLENABLE), vec![EAPD_ENABLE]);
    // Converter amplifier: output, left and right, gain 66, unmuted.
    let dac_amps = fake.payloads(0x12, VERB_SET_AMP_GAIN_MUTE);
    assert_eq!(dac_amps, vec![0xB042]);
    // Mixer: output amp gain 44, then input amp index 0 gain 44, both unmuted.
    let mixer_amps = fake.payloads(0x13, VERB_SET_AMP_GAIN_MUTE);
    assert_eq!(mixer_amps.len(), 2);
    assert_eq!(mixer_amps[0], 0xB02C);
    assert_eq!(mixer_amps[1], 0x702C);
    // Stream format and stream tag 1 / channel 0 programming and readback.
    assert_eq!(fake.payloads(0x12, VERB_SET_STREAM_FORMAT), vec![FORMAT_48K_16_STEREO]);
    assert_eq!(fake.payloads(0x12, VERB_SET_CHANNEL_STREAMID), vec![0x10]);
    let dac = fake.node(0x12).unwrap();
    assert_eq!(dac.format, 0x0011);
    assert_eq!(dac.stream, 0x10);
    let selector = fake.node(0x11).unwrap();
    assert_eq!(selector.selected, 5);
    let mixer = fake.node(0x13).unwrap();
    assert_eq!(mixer.selected, 0);
    let pin = fake.node(0x1A).unwrap();
    assert_eq!(pin.pin_control, PINCTL_OUT_EN);
    assert_eq!(pin.eapd, EAPD_ENABLE);
}

#[test]
fn codec_prefers_headphone_over_line_out_and_enables_hp_drive() {
    let mut nodes = Vec::new();
    let mut root = base_node(0);
    root.node_count = pack_nodes(1, 1);
    nodes.push(root);
    let mut audio_function = base_node(1);
    audio_function.function_type = GROUP_AUDIO_FUNCTION;
    audio_function.node_count = pack_nodes(2, 3);
    nodes.push(audio_function);
    let amp = 0x8003_4A4A;
    nodes.push(widget_node(2, WIDGET_AUDIO_OUT, WCAP_OUT_AMP, Vec::new(), false, 0, amp));
    // Line-out is listed first but ranks below the headphone pin.
    nodes.push(pin_node(3, JACK_LINE_OUT, 0, PINCAP_OUT, 0, vec![2]));
    nodes.push(pin_node(
        4,
        JACK_HP_OUT,
        0,
        PINCAP_OUT | PINCAP_HP_DRV,
        0,
        vec![2],
    ));
    let mut fake = FakeCodec::new(3, nodes);
    let path = configure(&mut fake, 3).expect("headphone path");
    assert_eq!(path.pin_nid, 4);
    assert_eq!(path.pin_name, "headphone");
    assert_eq!(path.dac_nid, 2);
    assert_eq!(path.path_len, 2);
    assert_eq!(
        fake.payloads(4, VERB_SET_PIN_WIDGET_CONTROL),
        vec![(PINCTL_OUT_EN | PINCTL_HP_EN) as u16]
    );
    assert!(fake.payloads(3, VERB_SET_PIN_WIDGET_CONTROL).is_empty());
}

#[test]
fn codec_falls_back_to_line_out_and_supports_long_conn_lists() {
    let mut fake = simple_codec(2, JACK_LINE_OUT, PINCAP_OUT, 0, true);
    let path = configure(&mut fake, 2).expect("line-out path");
    assert_eq!(path.pin_name, "line-out");
    assert_eq!(path.pin_nid, 3);
    assert_eq!(path.dac_nid, 2);
    assert_eq!(path.path_len, 2);
    assert_eq!(fake.payloads(3, VERB_SET_PIN_WIDGET_CONTROL), vec![PINCTL_OUT_EN as u16]);
}

#[test]
fn codec_rejects_digital_unconnected_and_input_only_pins() {
    // Digital pin only.
    let mut digital = simple_codec(0, JACK_SPEAKER, PINCAP_OUT | PINCAP_HDMI, 0, false);
    digital.node_mut(3).unwrap().caps |= WCAP_DIGITAL;
    assert_eq!(configure(&mut digital, 0).unwrap_err(), "no analog output path");

    // No physical connection.
    let mut unconnected = simple_codec(0, JACK_SPEAKER, PINCAP_OUT, 1, false);
    assert_eq!(configure(&mut unconnected, 0).unwrap_err(), "no analog output path");

    // Input-only pin.
    let mut input_only = simple_codec(0, JACK_SPEAKER, PINCAP_IN, 0, false);
    assert_eq!(configure(&mut input_only, 0).unwrap_err(), "no analog output path");

    // No audio function group at all.
    let mut nodes = Vec::new();
    let mut root = base_node(0);
    root.node_count = pack_nodes(1, 1);
    nodes.push(root);
    let mut vendor = base_node(1);
    vendor.function_type = 0x02;
    nodes.push(vendor);
    let mut empty = FakeCodec::new(0, nodes);
    assert_eq!(configure(&mut empty, 0).unwrap_err(), "no audio function group");

    // Broadcast address is not a codec.
    let mut fake = rich_codec(1);
    assert_eq!(configure(&mut fake, 15).unwrap_err(), "invalid codec address");
    assert!(fake.events.is_empty());
}

#[test]
fn codec_rejects_bad_stream_format_and_routing() {
    let mut bad_format = rich_codec(4);
    bad_format.wrong_format = true;
    assert_eq!(configure(&mut bad_format, 4).unwrap_err(), "codec rejected stream format");

    let mut bad_conv = rich_codec(4);
    bad_conv.wrong_conv = true;
    assert_eq!(configure(&mut bad_conv, 4).unwrap_err(), "codec rejected stream routing");

    let mut wrong_cad = rich_codec(4);
    assert_eq!(configure(&mut wrong_cad, 5).unwrap_err(), "wrong codec address");
}

// ---------------------------------------------------------------------------
// Volume conversion and WAV parsing/resampling

#[test]
fn volume_percent_maps_to_amp_gain_and_mute_bit() {
    assert_eq!(gain_for_percent(66, 0), 0);
    assert_eq!(gain_for_percent(66, 50), 33);
    assert_eq!(gain_for_percent(66, 100), 66);
    assert_eq!(gain_for_percent(66, 200), 66);
    assert_eq!(gain_for_percent(0, 100), 0);
    assert_eq!(gain_for_percent(1, 50), 1);
    assert_eq!(gain_for_percent(66, 25), 17);

    // 100 % on a 66-step amplifier: output amp, both channels, gain 66.
    assert_eq!(volume_amp_payload(66, 100, false), 0xB042);
    // 0 % is always muted, even when the mute flag is clear.
    assert_eq!(volume_amp_payload(66, 0, false), 0xB080);
    // Muted keeps the gain for a later unmute.
    assert_eq!(volume_amp_payload(66, 50, true), 0xB0A1);
    assert_eq!(volume_amp_payload(66, 50, false), 0xB021);
}

fn wav_bytes(rate: u32, channels: u16, bits: u16, format: u16, frames: &[(i16, i16)]) -> Vec<u8> {
    let mut data = Vec::new();
    for (left, right) in frames {
        data.extend_from_slice(&left.to_le_bytes());
        if channels == 2 {
            data.extend_from_slice(&right.to_le_bytes());
        }
    }
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36u32 + data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&format.to_le_bytes());
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&rate.to_le_bytes());
    bytes.extend_from_slice(&(rate * channels as u32 * (bits as u32 / 8)).to_le_bytes());
    bytes.extend_from_slice(&(channels * (bits / 8)).to_le_bytes());
    bytes.extend_from_slice(&bits.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&data);
    bytes
}

#[test]
fn wav_parser_accepts_16bit_44k_mono_and_stereo() {
    let stereo = wav_bytes(44_100, 2, 16, 1, &[(100, -100), (200, -200), (300, -300)]);
    let info = parse_wav(&stereo).expect("stereo WAV");
    assert_eq!(info, WavInfo {
        sample_rate: 44_100,
        channels: 2,
        bits: 16,
        data_offset: 44,
        data_len: 12,
        frames: 3,
    });

    let mono = wav_bytes(44_100, 1, 16, 1, &[(100, 0), (200, 0)]);
    let info = parse_wav(&mono).expect("mono WAV");
    assert_eq!(info.channels, 1);
    assert_eq!(info.data_offset, 44);
    assert_eq!(info.data_len, 4);
    assert_eq!(info.frames, 2);

    // Extra chunks before fmt and data, with odd padding, are skipped.
    let mut extra = Vec::new();
    extra.extend_from_slice(b"RIFF");
    extra.extend_from_slice(&0u32.to_le_bytes());
    extra.extend_from_slice(b"WAVE");
    extra.extend_from_slice(b"JUNK");
    extra.extend_from_slice(&3u32.to_le_bytes());
    extra.extend_from_slice(&[1, 2, 3, 0]);
    let base = wav_bytes(44_100, 2, 16, 1, &[(7, 8)]);
    extra.extend_from_slice(&base[12..]);
    let info = parse_wav(&extra).expect("WAV with junk chunk");
    assert_eq!(info.data_offset, 12 + 12 + 32);
    assert_eq!(info.frames, 1);
}

#[test]
fn wav_parser_rejects_wrong_formats_with_clear_errors() {
    let frames = [(0i16, 0i16)];
    assert_eq!(parse_wav(&wav_bytes(48_000, 2, 16, 1, &frames)).unwrap_err(),
        "unsupported sample rate (need 44100 Hz)");
    assert_eq!(parse_wav(&wav_bytes(44_100, 1, 8, 1, &frames)).unwrap_err(),
        "unsupported WAV sample size (need 16-bit)");
    assert_eq!(parse_wav(&wav_bytes(44_100, 3, 16, 1, &frames)).unwrap_err(),
        "unsupported channel count (need mono or stereo)");
    assert_eq!(parse_wav(&wav_bytes(44_100, 2, 16, 3, &frames)).unwrap_err(),
        "unsupported WAV encoding (need PCM)");
    assert_eq!(parse_wav(&vec![0u8; 4]).unwrap_err(), "file is too small for a WAV header");
    assert_eq!(parse_wav(b"RIFF\0\0\0\0AVI ").unwrap_err(), "not a RIFF/WAVE file");
    let mut truncated = wav_bytes(44_100, 2, 16, 1, &[(0, 0)]);
    truncated.truncate(30);
    assert_eq!(parse_wav(&truncated).unwrap_err(), "chunk extends past end of file");
    let mut no_data = wav_bytes(44_100, 2, 16, 1, &[]);
    no_data.truncate(36);
    assert_eq!(parse_wav(&no_data).unwrap_err(), "missing data chunk");
    let mut empty = wav_bytes(44_100, 2, 16, 1, &[]);
    empty.extend_from_slice(&0u32.to_le_bytes());
    assert_eq!(parse_wav(&empty).unwrap_err(), "WAV has no audio frames");
}

#[test]
fn wav_resampler_converts_44k_to_48k_stereo_with_silence_tail() {
    assert_eq!(output_frames(44_100), 48_000);
    assert_eq!(output_frames(441), 480);
    let frames = vec![(1000i16, -1000i16); 441];
    let bytes = wav_bytes(44_100, 2, 16, 1, &frames);
    let info = parse_wav(&bytes).unwrap();
    let mut source = PcmSource::new(&bytes, &info).unwrap();
    assert_eq!(source.total_frames(), 480);
    let mut ring = [0u8; RING_BYTES];
    for fragment in 0..FRAGMENTS {
        assert_eq!(source.fill_fragment(&mut ring, fragment), FRAGMENT_FRAMES);
    }
    assert_eq!(source.generated_frames(), FRAGMENTS as u64 * FRAGMENT_FRAMES as u64);
    // Constant input stays constant through interpolation on both channels.
    assert_eq!(sample(&ring, 0, 0), 1000);
    assert_eq!(sample(&ring, 0, 1), -1000);
    assert_eq!(sample(&ring, 479, 0), 1000);
    assert_eq!(sample(&ring, 479, 1), -1000);
    // After the converted audio the ring carries silence.
    assert_eq!(sample(&ring, 480, 0), 0);
    assert_eq!(sample(&ring, 480, 1), 0);
    assert_eq!(sample(&ring, 1024, 0), 0);
}

#[test]
fn wav_resampler_duplicates_mono_and_interpolates_ramps() {
    // A mono ramp: 0, 1000, 2000 over three source frames. At 48 kHz the
    // samples between them come from linear interpolation, on both channels.
    let mono = wav_bytes(44_100, 1, 16, 1, &[(0, 0), (1000, 0), (2000, 0)]);
    let info = parse_wav(&mono).unwrap();
    assert_eq!(info.frames, 3);
    let mut source = PcmSource::new(&mono, &info).unwrap();
    assert_eq!(source.total_frames(), 3);
    let mut ring = [0u8; RING_BYTES];
    source.fill_fragment(&mut ring, 0);
    assert_eq!(sample(&ring, 0, 0), 0);
    assert_eq!(sample(&ring, 0, 1), 0);
    // Output frame 1 is source position 44.1/48 = 0.91875 -> 919.
    let middle = sample(&ring, 1, 0);
    assert!(middle >= 918 && middle <= 920, "interpolated {}", middle);
    assert_eq!(sample(&ring, 1, 1), middle);
    // Output frame 2 sits at source position 1.8375: between 1000 and 2000.
    let second = sample(&ring, 2, 0);
    assert_eq!(sample(&ring, 2, 1), second);
    assert!(second >= 1800 && second <= 1900, "second {}", second);
    assert_eq!(sample(&ring, 3, 0), 0);
}

#[test]
fn wav_resampler_fills_multiple_rings_without_resetting_phase() {
    let frames = vec![(500i16, 500i16); 44_100];
    let bytes = wav_bytes(44_100, 2, 16, 1, &frames);
    let info = parse_wav(&bytes).unwrap();
    let mut source = PcmSource::new(&bytes, &info).unwrap();
    let mut ring = [0u8; RING_BYTES];
    let mut non_zero = 0usize;
    for round in 0..12 {
        for fragment in 0..FRAGMENTS {
            source.fill_fragment(&mut ring, fragment);
        }
        for frame in 0..FRAGMENTS * FRAGMENT_FRAMES {
            let at = round * FRAGMENTS * FRAGMENT_FRAMES + frame;
            let value = sample(&ring, frame, 0);
            if at < 48_000 {
                assert_eq!(value, 500, "frame {}", at);
                non_zero += 1;
            } else {
                assert_eq!(value, 0, "tail frame {}", at);
            }
        }
    }
    assert_eq!(non_zero, 48_000);
}
