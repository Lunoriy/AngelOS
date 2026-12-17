//! ANGEL AUDIO CODEC — codec, widget and output path probing.
//!
//! Everything here talks to the codec through a `Transport` trait, so the same
//! probing and mixer code runs against the real CORB/RIRB transport and against
//! a fake codec in host tests. No codec address, function group node or
//! converter number is fixed: addresses come from STATESTS, function groups
//! and widgets come from NODE_COUNT and the connection lists.

use super::protocol::*;

pub const MAX_WIDGETS: usize = 64;
pub const MAX_PATH: usize = 8;
pub const MAX_CONNECTIONS: usize = 32;

pub trait Transport {
    fn command(&mut self, cad: u8, nid: u8, verb: u16, payload: u16) -> Result<u32, &'static str>;
}

#[derive(Clone, Copy)]
struct Widget {
    nid: u8,
    caps: u32,
    kind: u8,
    conn_len: u8,
    conn_long: bool,
    pin_caps: u32,
    config_default: u32,
    amp_in_caps: u32,
    amp_out_caps: u32,
}

const EMPTY_WIDGET: Widget = Widget {
    nid: 0,
    caps: 0,
    kind: 0xFF,
    conn_len: 0,
    conn_long: false,
    pin_caps: 0,
    config_default: 0,
    amp_in_caps: 0,
    amp_out_caps: 0,
};

#[derive(Clone, Copy, Debug)]
pub struct OutputPath {
    pub codec_address: u8,
    pub function_nid: u8,
    pub dac_nid: u8,
    pub pin_nid: u8,
    pub pin_name: &'static str,
    pub gain: u8,
    pub gain_nid: u8,
    /// Widgets from the output converter to the pin, inclusive.
    pub path: [u8; MAX_PATH],
    pub path_len: usize,
}

fn parameter<T: Transport>(
    transport: &mut T,
    cad: u8,
    nid: u8,
    param: u8,
) -> Result<u32, &'static str> {
    transport.command(cad, nid, VERB_GET_PARAMETERS, param as u16)
}

fn find_widget(widgets: &[Widget], count: usize, nid: u8) -> Option<&Widget> {
    let mut index = 0;
    while index < count && index < widgets.len() {
        if widgets[index].nid == nid {
            return Some(&widgets[index]);
        }
        index += 1;
    }
    None
}

fn read_connections<T: Transport>(
    transport: &mut T,
    cad: u8,
    widget: &Widget,
    out: &mut [u8; MAX_CONNECTIONS],
    count: &mut usize,
) -> Result<(), &'static str> {
    *count = 0;
    if widget.conn_len == 0 || out.is_empty() {
        return Ok(());
    }
    let limit = (widget.conn_len as usize).min(out.len());
    let step: u16 = if widget.conn_long { 2 } else { 4 };
    let mut offset: u16 = 0;
    let mut previous = 0u8;
    while *count < limit && offset <= 0xFF {
        let response =
            transport.command(cad, widget.nid, VERB_GET_CONNECT_LIST, offset)?;
        let before = *count;
        decode_connections(
            response,
            widget.conn_long,
            &mut out[..limit],
            count,
            &mut previous,
        );
        if *count == before || response == 0 {
            break;
        }
        offset = offset.saturating_add(step);
    }
    Ok(())
}

fn connection_index<T: Transport>(
    transport: &mut T,
    cad: u8,
    widget: &Widget,
    target: u8,
) -> Result<Option<u8>, &'static str> {
    let mut connections = [0u8; MAX_CONNECTIONS];
    let mut count = 0usize;
    read_connections(transport, cad, widget, &mut connections, &mut count)?;
    let mut index = 0;
    while index < count {
        if connections[index] == target {
            return Ok(Some(index as u8));
        }
        index += 1;
    }
    Ok(None)
}

fn add_widget<T: Transport>(
    transport: &mut T,
    cad: u8,
    nid: u8,
    widgets: &mut [Widget; MAX_WIDGETS],
    count: &mut usize,
) -> Result<(), &'static str> {
    if *count >= MAX_WIDGETS || nid == 0 {
        return Ok(());
    }
    let caps = parameter(transport, cad, nid, PARAM_AUDIO_WIDGET_CAP)?;
    if caps == 0 {
        return Ok(());
    }
    let kind = widget_type(caps);
    if kind != WIDGET_AUDIO_OUT
        && kind != WIDGET_MIXER
        && kind != WIDGET_SELECTOR
        && kind != WIDGET_PIN
    {
        return Ok(());
    }
    let mut widget = Widget {
        nid,
        caps,
        kind,
        conn_len: 0,
        conn_long: false,
        pin_caps: 0,
        config_default: 0,
        amp_in_caps: 0,
        amp_out_caps: 0,
    };
    if kind == WIDGET_PIN {
        widget.pin_caps = parameter(transport, cad, nid, PARAM_PIN_CAP)?;
        widget.config_default = transport.command(cad, nid, VERB_GET_CONFIG_DEFAULT, 0)?;
    }
    if kind != WIDGET_AUDIO_OUT && caps & WCAP_CONN_LIST != 0 {
        let info = parameter(transport, cad, nid, PARAM_CONNLIST_LEN)?;
        let (len, long_form) = connection_list_info(info);
        widget.conn_len = len;
        widget.conn_long = long_form;
    }
    if caps & WCAP_IN_AMP != 0 {
        widget.amp_in_caps = parameter(transport, cad, nid, PARAM_AMP_IN_CAP)?;
    }
    if caps & WCAP_OUT_AMP != 0 {
        widget.amp_out_caps = parameter(transport, cad, nid, PARAM_AMP_OUT_CAP)?;
    }
    widgets[*count] = widget;
    *count += 1;
    Ok(())
}

fn scan_widgets<T: Transport>(
    transport: &mut T,
    cad: u8,
    afg: u8,
    widgets: &mut [Widget; MAX_WIDGETS],
) -> Result<usize, &'static str> {
    let mut count = 0usize;
    let info = parameter(transport, cad, afg, PARAM_NODE_COUNT)?;
    let (start, nodes) = node_range(info);
    if nodes > 0 {
        let mut index = 0usize;
        while index < nodes as usize {
            let nid = start as u16 + index as u16;
            if nid > 0 && nid <= 127 && nid != afg as u16 {
                add_widget(transport, cad, nid as u8, widgets, &mut count)?;
            }
            index += 1;
        }
    }
    if count == 0 {
        let mut nid = 1u16;
        while nid <= 127 {
            if nid != afg as u16 {
                add_widget(transport, cad, nid as u8, widgets, &mut count)?;
            }
            nid += 1;
        }
    }
    Ok(count)
}

fn find_audio_function<T: Transport>(transport: &mut T, cad: u8) -> Result<u8, &'static str> {
    let root = parameter(transport, cad, 0, PARAM_NODE_COUNT)?;
    let (start, nodes) = node_range(root);
    if nodes > 0 {
        let mut index = 0usize;
        while index < nodes as usize {
            let nid = start as u16 + index as u16;
            if nid > 0 && nid <= 127 {
                let kind = parameter(transport, cad, nid as u8, PARAM_FUNCTION_TYPE)?;
                if kind & 0xFF == GROUP_AUDIO_FUNCTION as u32 {
                    return Ok(nid as u8);
                }
            }
            index += 1;
        }
    }
    let mut nid = 1u8;
    loop {
        let kind = parameter(transport, cad, nid, PARAM_FUNCTION_TYPE)?;
        if kind & 0xFF == GROUP_AUDIO_FUNCTION as u32 {
            return Ok(nid);
        }
        if nid == 127 {
            break;
        }
        nid += 1;
    }
    Err("no audio function group")
}

fn search_to_dac<T: Transport>(
    transport: &mut T,
    cad: u8,
    widgets: &[Widget],
    widget_count: usize,
    nid: u8,
    reversed: &mut [u8; MAX_PATH],
    depth: usize,
) -> Result<Option<usize>, &'static str> {
    if depth >= MAX_PATH {
        return Ok(None);
    }
    let widget = match find_widget(widgets, widget_count, nid) {
        Some(widget) => *widget,
        None => return Ok(None),
    };
    reversed[depth] = nid;
    if widget.kind == WIDGET_AUDIO_OUT {
        return Ok(Some(depth + 1));
    }
    if widget.kind != WIDGET_MIXER
        && widget.kind != WIDGET_SELECTOR
        && widget.kind != WIDGET_PIN
    {
        return Ok(None);
    }
    if depth + 1 >= MAX_PATH || widget.conn_len == 0 {
        return Ok(None);
    }
    let mut connections = [0u8; MAX_CONNECTIONS];
    let mut count = 0usize;
    read_connections(transport, cad, &widget, &mut connections, &mut count)?;
    let mut index = 0;
    while index < count {
        let next = connections[index];
        if next == 0 || next == nid {
            index += 1;
            continue;
        }
        let mut seen = false;
        let mut probe = 0usize;
        while probe <= depth {
            if reversed[probe] == next {
                seen = true;
                break;
            }
            probe += 1;
        }
        if seen {
            index += 1;
            continue;
        }
        if let Some(length) =
            search_to_dac(transport, cad, widgets, widget_count, next, reversed, depth + 1)?
        {
            return Ok(Some(length));
        }
        index += 1;
    }
    Ok(None)
}

fn select_path<T: Transport>(
    transport: &mut T,
    cad: u8,
    widgets: &[Widget],
    widget_count: usize,
    pin: &Widget,
    reversed: &mut [u8; MAX_PATH],
) -> Result<Option<usize>, &'static str> {
    if let Some(length) =
        search_to_dac(transport, cad, widgets, widget_count, pin.nid, reversed, 0)?
    {
        return Ok(Some(length));
    }
    Ok(None)
}

fn apply_amp<T: Transport>(
    transport: &mut T,
    cad: u8,
    nid: u8,
    input: bool,
    index: u8,
) -> Result<u8, &'static str> {
    let raw_caps = if input {
        parameter(transport, cad, nid, PARAM_AMP_IN_CAP)?
    } else {
        parameter(transport, cad, nid, PARAM_AMP_OUT_CAP)?
    };
    let gain = sane_gain(raw_caps);
    let payload = amp_payload(gain, !input, input, index, true, true, false);
    transport.command(cad, nid, VERB_SET_AMP_GAIN_MUTE, payload)?;
    Ok(gain)
}

/// Probe one codec address, choose the analog output path, unmute it and route
/// the output converter to stream tag 1 with 48 kHz, 16-bit, stereo format.
pub fn configure<T: Transport>(transport: &mut T, cad: u8) -> Result<OutputPath, &'static str> {
    if cad >= 15 {
        return Err("invalid codec address");
    }
    let afg = find_audio_function(transport, cad)?;
    transport.command(cad, afg, VERB_SET_POWER_STATE, 0)?;

    let mut widgets = [EMPTY_WIDGET; MAX_WIDGETS];
    let widget_count = scan_widgets(transport, cad, afg, &mut widgets)?;
    if widget_count == 0 {
        return Err("no audio widgets");
    }

    let mut chosen = [0u8; MAX_PATH];
    let mut chosen_len = 0usize;
    let mut pin_nid = 0u8;
    let mut pin = EMPTY_WIDGET;
    let mut rank_wanted = 0u8;
    while rank_wanted <= 2 && chosen_len == 0 {
        let mut index = 0usize;
        while index < widget_count {
            let widget = widgets[index];
            if widget.kind == WIDGET_PIN
                && output_pin_rank(widget.caps, widget.pin_caps, widget.config_default)
                    == Some(rank_wanted)
            {
                let mut reversed = [0u8; MAX_PATH];
                if let Some(length) =
                    select_path(transport, cad, &widgets, widget_count, &widget, &mut reversed)?
                {
                    let mut position = 0;
                    while position < length {
                        chosen[position] = reversed[length - 1 - position];
                        position += 1;
                    }
                    chosen_len = length;
                    pin_nid = widget.nid;
                    pin = widget;
                    break;
                }
            }
            index += 1;
        }
        rank_wanted += 1;
    }
    if chosen_len == 0 {
        return Err("no analog output path");
    }
    let dac_nid = chosen[0];
    let gain;

    // Bring every widget on the path to D0.
    let mut position = 0usize;
    while position < chosen_len {
        transport.command(cad, chosen[position], VERB_SET_POWER_STATE, 0)?;
        position += 1;
    }

    // Select the connection toward the converter on mixers and selectors.
    position = 1;
    while position < chosen_len {
        let widget = match find_widget(&widgets, widget_count, chosen[position]) {
            Some(widget) => *widget,
            None => return Err("path widget disappeared"),
        };
        if (widget.kind == WIDGET_MIXER || widget.kind == WIDGET_SELECTOR)
            && widget.conn_len > 0
        {
            let upstream = chosen[position - 1];
            if let Some(connection) =
                connection_index(transport, cad, &widget, upstream)?
            {
                transport.command(cad, widget.nid, VERB_SET_CONNECT_SEL, connection as u16)?;
            }
        }
        position += 1;
    }

    // Enable the pin, power the external amplifier when the pin has one, and
    // unmute every amplifier stage from converter to jack at a safe gain.
    transport.command(
        cad,
        pin_nid,
        VERB_SET_PIN_WIDGET_CONTROL,
        pin_control(pin.config_default, pin.pin_caps) as u16,
    )?;
    if pin.pin_caps & PINCAP_EAPD != 0 {
        transport.command(cad, pin_nid, VERB_SET_EAPD_BTLENABLE, EAPD_ENABLE)?;
    }

    let mut dac_gain = 0u8;
    let mut gain_nid = 0u8;
    position = 0;
    while position < chosen_len {
        let widget = match find_widget(&widgets, widget_count, chosen[position]) {
            Some(widget) => *widget,
            None => return Err("path widget disappeared"),
        };
        let input_index = if position == chosen_len - 1 || position == 0 {
            0u8
        } else {
            connection_index(
                transport,
                cad,
                &widget,
                chosen[position - 1],
            )?
            .unwrap_or(0)
        };
        if widget.caps & WCAP_OUT_AMP != 0 {
            let value = apply_amp(transport, cad, widget.nid, false, 0)?;
            if widget.nid == dac_nid {
                dac_gain = value;
                gain_nid = widget.nid;
            } else if dac_gain == 0 && position == chosen_len - 1 {
                dac_gain = value;
                gain_nid = widget.nid;
            }
        }
        if widget.caps & WCAP_IN_AMP != 0 {
            let _ = apply_amp(transport, cad, widget.nid, true, input_index)?;
        }
        position += 1;
    }
    gain = dac_gain;

    transport.command(
        cad,
        dac_nid,
        VERB_SET_STREAM_FORMAT,
        FORMAT_48K_16_STEREO,
    )?;
    let stream_id = channel_stream_id(STREAM_TAG, 0);
    transport.command(
        cad,
        dac_nid,
        VERB_SET_CHANNEL_STREAMID,
        stream_id,
    )?;
    let format = transport.command(cad, dac_nid, VERB_GET_STREAM_FORMAT, 0)?;
    if format & 0xFFFF != FORMAT_48K_16_STEREO as u32 {
        return Err("codec rejected stream format");
    }
    let converter = transport.command(cad, dac_nid, VERB_GET_CONV, 0)?;
    if converter & 0xFF != stream_id as u32 {
        return Err("codec rejected stream routing");
    }

    let pin_name = pin_device_name(pin_device(pin.config_default));
    let mut path = [0u8; MAX_PATH];
    let mut index = 0usize;
    while index < chosen_len {
        path[index] = chosen[index];
        index += 1;
    }
    Ok(OutputPath {
        codec_address: cad,
        function_nid: afg,
        dac_nid,
        pin_nid,
        pin_name,
        gain,
        gain_nid,
        path,
        path_len: chosen_len,
    })
}
