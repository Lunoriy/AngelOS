//! ANGEL AUDIO PROTOCOL — Intel High Definition Audio registers and codec verbs.
//!
//! The constants and small helpers in this file have no device state. Controller,
//! codec and host tests share them, so register offsets, verb encodings and
//! amplifier arithmetic are checked in one place.

pub const PCI_CLASS_MULTIMEDIA: u8 = 0x04;
pub const PCI_SUBCLASS_HDA: u8 = 0x03;
pub const MMIO_BYTES: usize = 0x4000;

// Controller registers.
pub const REG_GCAP: u32 = 0x00;
pub const REG_VMIN: u32 = 0x02;
pub const REG_VMAJ: u32 = 0x03;
pub const REG_GCTL: u32 = 0x08;
pub const REG_STATESTS: u32 = 0x0E;
pub const REG_INTCTL: u32 = 0x20;
pub const REG_CORBLBASE: u32 = 0x40;
pub const REG_CORBUBASE: u32 = 0x44;
pub const REG_CORBWP: u32 = 0x48;
pub const REG_CORBRP: u32 = 0x4A;
pub const REG_CORBCTL: u32 = 0x4C;
pub const REG_CORBSTS: u32 = 0x4D;
pub const REG_CORBSIZE: u32 = 0x4E;
pub const REG_RIRBLBASE: u32 = 0x50;
pub const REG_RIRBUBASE: u32 = 0x54;
pub const REG_RIRBWP: u32 = 0x58;
pub const REG_RINTCNT: u32 = 0x5A;
pub const REG_RIRBCTL: u32 = 0x5C;
pub const REG_RIRBSTS: u32 = 0x5D;
pub const REG_RIRBSIZE: u32 = 0x5E;

pub const GCTL_RESET: u32 = 1 << 0;
pub const CORBCTL_RUN: u8 = 1 << 1;
pub const RIRBCTL_DMA_EN: u8 = 1 << 1;
pub const RIRBCTL_IRQ_EN: u8 = 1 << 0;
pub const CORBRP_RESET: u16 = 1 << 15;
pub const RIRBWP_RESET: u16 = 1 << 15;
pub const STATESTS_MASK: u16 = 0x7FFF;

pub const CORB_ENTRY_BYTES: usize = 4;
pub const RIRB_ENTRY_BYTES: usize = 8;
pub const MAX_RING_ENTRIES: usize = 256;

// Stream descriptor registers, relative to the descriptor base.
pub const SD_BASE: u32 = 0x80;
pub const SD_STRIDE: u32 = 0x20;
pub const SD_CTL: u32 = 0x00;
pub const SD_STS: u32 = 0x03;
pub const SD_LPIB: u32 = 0x04;
pub const SD_CBL: u32 = 0x08;
pub const SD_LVI: u32 = 0x0C;
pub const SD_FORMAT: u32 = 0x12;
pub const SD_BDLPL: u32 = 0x18;
pub const SD_BDLPU: u32 = 0x1C;

pub const SD_CTL_SRST: u32 = 1 << 0;
pub const SD_CTL_RUN: u32 = 1 << 1;
pub const SD_CTL_IOCE: u32 = 1 << 2;
pub const SD_CTL_STREAM_TAG_SHIFT: u32 = 20;
pub const SD_CTL_STREAM_TAG_MASK: u32 = 0xF << SD_CTL_STREAM_TAG_SHIFT;
pub const SD_STS_FIFO_READY: u8 = 1 << 5;
pub const SD_STS_DESC_ERR: u8 = 1 << 4;
pub const SD_STS_FIFO_ERR: u8 = 1 << 3;
pub const SD_STS_COMPLETE: u8 = 1 << 2;
pub const SD_INT_MASK: u8 = SD_STS_DESC_ERR | SD_STS_FIFO_ERR | SD_STS_COMPLETE;

// Stream format: 48 kHz, 16-bit samples, stereo. Channel count is stored minus
// one in bits 3:0, sample size in bits 6:4 (1 = 16 bit), base rate bit 14 = 0
// (48 kHz), and bits 7 and 15 = 0 (linear PCM).
pub const FORMAT_48K_16_STEREO: u16 = 0x0011;
pub const STREAM_TAG: u8 = 1;

// Buffer descriptor list entries: 64-bit address, 32-bit byte count, 32-bit
// flags. Bit 0 requests an interrupt when the entry completes.
pub const BDL_ENTRY_BYTES: usize = 16;
pub const BDL_FLAG_IOC: u32 = 1 << 0;

pub fn build_bdl_entry(entry: &mut [u8; BDL_ENTRY_BYTES], address: u64, bytes: u32, flags: u32) {
    entry[0..8].copy_from_slice(&address.to_le_bytes());
    entry[8..12].copy_from_slice(&bytes.to_le_bytes());
    entry[12..16].copy_from_slice(&flags.to_le_bytes());
}

pub fn bdl_address(entry: &[u8; BDL_ENTRY_BYTES]) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&entry[0..8]);
    u64::from_le_bytes(raw)
}

pub fn bdl_bytes(entry: &[u8; BDL_ENTRY_BYTES]) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&entry[8..12]);
    u32::from_le_bytes(raw)
}

pub fn bdl_flags(entry: &[u8; BDL_ENTRY_BYTES]) -> u32 {
    let mut raw = [0u8; 4];
    raw.copy_from_slice(&entry[12..16]);
    u32::from_le_bytes(raw)
}

/// Output and input stream counts from GCAP. Bits 15:12 hold the output count,
/// bits 11:8 the input count and bits 7:3 the bidirectional count.
pub fn stream_counts(gcap: u16) -> (u8, u8) {
    let inputs = ((gcap >> 8) & 0xF) as u8;
    let outputs = ((gcap >> 12) & 0xF) as u8;
    (inputs, outputs)
}

/// Stream descriptors are ordered inputs first, then outputs, then
/// bidirectional streams. Return the register offset of an output descriptor.
pub fn output_stream_offset(gcap: u16, output_index: usize) -> Option<u32> {
    let (inputs, outputs) = stream_counts(gcap);
    if output_index >= outputs as usize {
        return None;
    }
    let index = inputs as u32 + output_index as u32;
    Some(SD_BASE + index * SD_STRIDE)
}

/// Entries represented by a CORB/RIRBSIZE value. The two low bits select the
/// ring: 0 = 2, 1 = 16, 2 = 256 entries.
pub fn ring_entries(size_register: u8) -> u16 {
    match size_register & 0x3 {
        2 => 256,
        1 => 16,
        _ => 2,
    }
}

/// Pointer mask for a ring size. The hardware pointer field is 1, 4 or 8 bits.
pub fn ring_pointer_mask(entries: u16) -> u8 {
    match entries {
        256 => 0xFF,
        16 => 0x0F,
        _ => 0x01,
    }
}

/// Pick the largest ring size the controller advertises.
pub fn ring_size_select(capabilities: u8) -> u8 {
    if capabilities & 0x40 != 0 {
        2
    } else if capabilities & 0x20 != 0 {
        1
    } else {
        0
    }
}

// Codec verbs.
pub const VERB_GET_STREAM_FORMAT: u16 = 0x0A00;
pub const VERB_GET_CONV: u16 = 0x0F06;
pub const VERB_GET_PARAMETERS: u16 = 0x0F00;
pub const VERB_GET_CONNECT_LIST: u16 = 0x0F02;
pub const VERB_GET_CONFIG_DEFAULT: u16 = 0x0F1C;
pub const VERB_SET_STREAM_FORMAT: u16 = 0x0200;
pub const VERB_SET_AMP_GAIN_MUTE: u16 = 0x0300;
pub const VERB_SET_CONNECT_SEL: u16 = 0x0701;
pub const VERB_SET_POWER_STATE: u16 = 0x0705;
pub const VERB_SET_CHANNEL_STREAMID: u16 = 0x0706;
pub const VERB_SET_PIN_WIDGET_CONTROL: u16 = 0x0707;
pub const VERB_SET_EAPD_BTLENABLE: u16 = 0x070C;

// Codec parameters.
pub const PARAM_VENDOR_ID: u8 = 0x00;
pub const PARAM_NODE_COUNT: u8 = 0x04;
pub const PARAM_FUNCTION_TYPE: u8 = 0x05;
pub const PARAM_AUDIO_WIDGET_CAP: u8 = 0x09;
pub const PARAM_PIN_CAP: u8 = 0x0C;
pub const PARAM_AMP_IN_CAP: u8 = 0x0D;
pub const PARAM_CONNLIST_LEN: u8 = 0x0E;
pub const PARAM_AMP_OUT_CAP: u8 = 0x12;
pub const GROUP_AUDIO_FUNCTION: u8 = 0x01;
pub const WIDGET_AUDIO_OUT: u8 = 0x00;
pub const WIDGET_AUDIO_IN: u8 = 0x01;
pub const WIDGET_MIXER: u8 = 0x02;
pub const WIDGET_SELECTOR: u8 = 0x03;
pub const WIDGET_PIN: u8 = 0x04;
pub const WIDGET_POWER: u8 = 0x05;
pub const WIDGET_KNOB: u8 = 0x06;
pub const WIDGET_BEEP: u8 = 0x07;
pub const WIDGET_VENDOR: u8 = 0x0F;

pub const WCAP_IN_AMP: u32 = 1 << 1;
pub const WCAP_OUT_AMP: u32 = 1 << 2;
pub const WCAP_AMP_OVRD: u32 = 1 << 3;
pub const WCAP_CONN_LIST: u32 = 1 << 8;
pub const WCAP_DIGITAL: u32 = 1 << 9;
pub const WCAP_POWER: u32 = 1 << 10;
pub const WCAP_TYPE_SHIFT: u32 = 20;
pub const WCAP_TYPE_MASK: u32 = 0xF;

pub const PINCAP_HP_DRV: u32 = 1 << 3;
pub const PINCAP_OUT: u32 = 1 << 4;
pub const PINCAP_IN: u32 = 1 << 5;
pub const PINCAP_HDMI: u32 = 1 << 7;
pub const PINCAP_EAPD: u32 = 1 << 16;
pub const PINCAP_DP: u32 = 1 << 24;
pub const PINCTL_OUT_EN: u8 = 1 << 6;
pub const PINCTL_HP_EN: u8 = 1 << 7;
pub const EAPD_ENABLE: u16 = 1 << 1;

pub const JACK_LINE_OUT: u8 = 0;
pub const JACK_SPEAKER: u8 = 1;
pub const JACK_HP_OUT: u8 = 2;

pub const AMP_SET_OUTPUT: u16 = 1 << 15;
pub const AMP_SET_INPUT: u16 = 1 << 14;
pub const AMP_SET_LEFT: u16 = 1 << 13;
pub const AMP_SET_RIGHT: u16 = 1 << 12;
pub const AMP_SET_INDEX_SHIFT: u16 = 8;
pub const AMP_MUTE: u16 = 1 << 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AmpCaps {
    pub offset: u8,
    pub steps: u8,
    pub step_size: u8,
    pub mute: bool,
}

pub fn amp_caps(raw: u32) -> AmpCaps {
    AmpCaps {
        offset: (raw & 0x7F) as u8,
        steps: ((raw >> 8) & 0x7F) as u8,
        step_size: ((raw >> 16) & 0x7F) as u8,
        mute: raw & (1 << 31) != 0,
    }
}

/// Gain value about 6 dB below the 0 dB point, never above it. Each step is
/// 0.25 dB; the 0 dB index is `offset` and the usable range ends at `steps`.
pub fn sane_gain(raw: u32) -> u8 {
    let caps = amp_caps(raw);
    let ceiling = caps.steps.min(caps.offset);
    let attenuation = if caps.step_size == 0 {
        0
    } else {
        (24 + caps.step_size as u16 - 1) / caps.step_size as u16
    };
    let gain = (ceiling as u16).saturating_sub(attenuation);
    gain.min(0x7F) as u8
}

pub fn amp_payload(
    gain: u8,
    output: bool,
    input: bool,
    index: u8,
    left: bool,
    right: bool,
    mute: bool,
) -> u16 {
    let mut payload = (gain & 0x7F) as u16;
    if output {
        payload |= AMP_SET_OUTPUT;
    }
    if input {
        payload |= AMP_SET_INPUT;
    }
    if left {
        payload |= AMP_SET_LEFT;
    }
    if right {
        payload |= AMP_SET_RIGHT;
    }
    if mute {
        payload |= AMP_MUTE;
    }
    payload |= ((index & 0xF) as u16) << AMP_SET_INDEX_SHIFT;
    payload
}

/// Scale a 0..100 volume percent onto a codec amplifier's gain steps. The
/// result is rounded to the nearest step and never exceeds `max_gain`.
pub fn gain_for_percent(max_gain: u8, percent: u8) -> u8 {
    let percent = percent.min(100) as u16;
    ((max_gain as u16 * percent + 50) / 100) as u8
}

/// Amplifier payload for a volume percent and mute flag. Both channels are
/// set together; a zero percent also mutes the amplifier.
pub fn volume_amp_payload(max_gain: u8, percent: u8, muted: bool) -> u16 {
    let gain = gain_for_percent(max_gain, percent);
    amp_payload(gain, true, false, 0, true, true, muted || percent == 0)
}

/// 32-bit codec command: address in 31:28, node in 27:20, verb in 19:8 and
/// payload in 7:0 (12-bit verbs) or verb nibble in 19:16 and payload in 15:0
/// (4-bit verbs).
pub fn hda_command(cad: u8, nid: u8, verb: u16, payload: u16) -> u32 {
    ((cad as u32 & 0xF) << 28)
        | ((nid as u32 & 0x7F) << 20)
        | (((verb as u32) & 0xFFF) << 8)
        | (payload as u32 & 0xFFFF)
}

pub fn response_codec(extra: u32) -> u8 {
    (extra & 0xF) as u8
}

pub fn response_unsolicited(extra: u32) -> bool {
    extra & (1 << 4) != 0
}

/// Node count parameter: low byte is the number of nodes, bits 23:16 are the
/// first node number.
pub fn node_range(response: u32) -> (u8, u8) {
    (((response >> 16) & 0xFF) as u8, (response & 0xFF) as u8)
}

pub fn widget_type(widget_caps: u32) -> u8 {
    ((widget_caps >> WCAP_TYPE_SHIFT) & WCAP_TYPE_MASK) as u8
}

pub fn pin_device(config_default: u32) -> u8 {
    ((config_default >> 20) & 0xF) as u8
}

pub fn pin_connectivity(config_default: u32) -> u8 {
    ((config_default >> 30) & 0x3) as u8
}

/// Rank an output pin for analog playback: speaker first, then headphone,
/// then line-out. Digital, input-only and unconnected pins are refused.
pub fn output_pin_rank(widget_caps: u32, pin_caps: u32, config_default: u32) -> Option<u8> {
    if widget_caps & WCAP_DIGITAL != 0 || pin_caps & (PINCAP_HDMI | PINCAP_DP) != 0 {
        return None;
    }
    if pin_caps & PINCAP_OUT == 0 || pin_connectivity(config_default) == 1 {
        return None;
    }
    match pin_device(config_default) {
        JACK_SPEAKER => Some(0),
        JACK_HP_OUT => Some(1),
        JACK_LINE_OUT => Some(2),
        _ => None,
    }
}

pub fn pin_control(config_default: u32, _pin_caps: u32) -> u8 {
    if pin_device(config_default) == JACK_HP_OUT {
        PINCTL_OUT_EN | PINCTL_HP_EN
    } else {
        PINCTL_OUT_EN
    }
}

pub fn pin_device_name(device: u8) -> &'static str {
    match device {
        JACK_SPEAKER => "speaker",
        JACK_HP_OUT => "headphone",
        JACK_LINE_OUT => "line-out",
        _ => "analog-out",
    }
}

/// Connection list length parameter: bits 6:0 are the entry count, bit 7
/// selects long-form NIDs (16-bit entries, two per dword).
pub fn connection_list_info(response: u32) -> (u8, bool) {
    ((response & 0x7F) as u8, response & 0x80 != 0)
}

/// Decode up to four short-form or two long-form connection entries from one
/// GET_CONNECT_LIST response. Ranges append the nodes after the previous NID.
pub fn decode_connections(
    response: u32,
    long_form: bool,
    out: &mut [u8],
    count: &mut usize,
    previous: &mut u8,
) {
    let entries = if long_form { 2 } else { 4 };
    let bits = if long_form { 16 } else { 8 };
    let mask = if long_form { 0x7FFF } else { 0x7F };
    let range_bit = 1u32 << (bits - 1);
    let mut slot = 0;
    while slot < entries && *count < out.len() {
        let raw = (response >> (slot * bits)) & ((1u32 << bits) - 1);
        let value = (raw & mask) as u8;
        if value == 0 {
            break;
        }
        if raw & range_bit != 0 {
            let mut node = previous.wrapping_add(1);
            while node <= value && *count < out.len() {
                out[*count] = node;
                *count += 1;
                if node == 0xFF {
                    break;
                }
                node += 1;
            }
        } else {
            out[*count] = value;
            *count += 1;
        }
        *previous = value;
        slot += 1;
    }
}

/// Build the command to route an output converter to a stream and channel 0.
pub fn channel_stream_id(stream_tag: u8, channel: u8) -> u16 {
    (((stream_tag & 0xF) as u16) << 4) | (channel & 0xF) as u16
}

/// Stream descriptor control word for a stopped descriptor with a stream tag.
pub fn stream_control(stream_tag: u8) -> u32 {
    (stream_tag as u32 & 0xF) << SD_CTL_STREAM_TAG_SHIFT
}
