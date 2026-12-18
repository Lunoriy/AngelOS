//! HID report descriptor parser and report decoder for pointer and touch
//! digitizer interfaces.
//!
//! The xHCI driver reads the HID report descriptor with a control transfer
//! (GET_DESCRIPTOR, type 0x22) and hands the bytes to [`parse`]. The parser
//! keeps only the input fields the desktop understands: mouse buttons and X/Y
//! (relative or absolute), or touch contacts with tip, contact id and contact
//! count. The descriptor is decoded once, so an interrupt report is turned into
//! a pointer or touch frame without touching the descriptor again.
//!
//! This file has no controller and no `std`, so `tests/multitouch.rs` compiles
//! it into a host binary unchanged.

pub const MAX_FIELDS: usize = 64;
pub const MAX_CONTACTS: usize = 10;

/// Kind of HID application collection this layout describes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Relative mouse or absolute pointer/tablet.
    Mouse { absolute: bool },
    /// Touch screen or touch pad digitizer.
    Touch,
}

/// One scalar input field of a report, with its position counted in bits from
/// the start of the report payload (after the report id byte when ids are used).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Field {
    pub report_id: u8,
    pub bit_offset: u16,
    pub size: u8,
    pub usage_page: u16,
    pub usage: u16,
    pub logical_min: i32,
    pub logical_max: i32,
    pub relative: bool,
}

/// Decoded input fields of one HID interface.
#[derive(Clone, Copy)]
pub struct ReportLayout {
    pub valid: bool,
    pub kind: Kind,
    pub uses_ids: bool,
    pub max_input_bits: u16,
    pub fields: [Field; MAX_FIELDS],
    pub field_count: usize,
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
    /// Highest number of contacts the device declares it can report.
    pub max_contacts: u8,
    /// True only when the descriptor reports contact id, contact count and at
    /// least three contacts. A plain pointer never promises a multi-touch
    /// gesture.
    pub multi_touch: bool,
    pub has_x: bool,
    pub has_y: bool,
}

/// Small copy of the geometry and capability bits a gesture tracker needs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TouchGeometry {
    pub multi_touch: bool,
    pub x_min: i32,
    pub x_max: i32,
    pub y_min: i32,
    pub y_max: i32,
}

impl ReportLayout {
    pub fn geometry(&self) -> TouchGeometry {
        TouchGeometry {
            multi_touch: self.valid && self.kind == Kind::Touch && self.multi_touch,
            x_min: self.x_min,
            x_max: self.x_max,
            y_min: self.y_min,
            y_max: self.y_max,
        }
    }

    pub const EMPTY: ReportLayout = ReportLayout {
        valid: false,
        kind: Kind::Mouse { absolute: false },
        uses_ids: false,
        max_input_bits: 0,
        fields: [Field {
            report_id: 0,
            bit_offset: 0,
            size: 0,
            usage_page: 0,
            usage: 0,
            logical_min: 0,
            logical_max: 0,
            relative: false,
        }; MAX_FIELDS],
        field_count: 0,
        x_min: 0,
        x_max: 0,
        y_min: 0,
        y_max: 0,
        max_contacts: 0,
        multi_touch: false,
        has_x: false,
        has_y: false,
    };
}

/// One contact decoded from a touch report. `down` is the Tip Switch; a report
/// that omits it is treated as a touch down.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TouchContact {
    pub id: u8,
    pub down: bool,
    pub x: i32,
    pub y: i32,
}

impl TouchContact {
    pub const NONE: TouchContact = TouchContact { id: 0, down: false, x: 0, y: 0 };
}

/// Decoded touch input report. `count` is the Contact Count field when the
/// device reports one: a per-finger report can carry one contact while `count`
/// says how many fingers are on the surface. `len` is the number of contacts
/// actually present in this report.
#[derive(Clone, Copy, Debug)]
pub struct TouchFrame {
    pub count: u8,
    pub contacts: [TouchContact; MAX_CONTACTS],
    pub len: usize,
}

impl TouchFrame {
    pub const EMPTY: TouchFrame = TouchFrame {
        count: 0,
        contacts: [TouchContact::NONE; MAX_CONTACTS],
        len: 0,
    };
}

/// One decoded input report.
#[derive(Clone, Copy, Debug)]
pub enum Decoded {
    Mouse {
        buttons: u8,
        x: i32,
        y: i32,
        wheel: i32,
        absolute: bool,
    },
    Touch(TouchFrame),
}

#[derive(Clone, Copy, Default)]
struct LocalUsage {
    page: u16,
    usage: u16,
}

fn read_item_value(bytes: &[u8], size: usize, signed: bool) -> i32 {
    let mut raw = 0u32;
    let mut index = 0usize;
    while index < size && index < 4 {
        raw |= (bytes[index] as u32) << (8 * index);
        index += 1;
    }
    if signed && size > 0 && size < 4 {
        let sign = 1u32 << (size * 8 - 1);
        if raw & sign != 0 {
            raw |= !((1u32 << (size * 8)) - 1);
        }
    }
    raw as i32
}

fn app_kind(page: u16, usage: u16) -> Option<Kind> {
    if page == 0x0D && (usage == 0x04 || usage == 0x05) {
        Some(Kind::Touch)
    } else if page == 0x01 && (usage == 0x02 || usage == 0x01) {
        Some(Kind::Mouse { absolute: false })
    } else {
        None
    }
}

fn relevant(kind: Option<Kind>, page: u16, usage: u16) -> bool {
    match kind {
        Some(Kind::Mouse { .. }) => {
            (page == 0x09 && (1..=5).contains(&usage))
                || (page == 0x01 && (usage == 0x30 || usage == 0x31 || usage == 0x38))
        }
        Some(Kind::Touch) => {
            (usage == 0x30 || usage == 0x31)
                || (page == 0x0D
                    && (usage == 0x42 || usage == 0x47 || usage == 0x51 || usage == 0x54))
        }
        None => false,
    }
}

/// Parse a HID report descriptor. Returns `None` when the application
/// collection is neither a pointer/mouse nor a touch screen/touch pad, or when
/// the descriptor is malformed.
pub fn parse(bytes: &[u8]) -> Option<ReportLayout> {
    let mut layout = ReportLayout::EMPTY;
    let mut usage_page = 0u16;
    let mut logical_min = 0i32;
    let mut logical_max = 0i32;
    let mut report_size = 0u8;
    let mut report_count = 0u16;
    let mut report_id = 0u8;
    let mut uses_ids = false;
    let mut local: [LocalUsage; 16] = [LocalUsage { page: 0, usage: 0 }; 16];
    let mut local_len = 0usize;
    let mut usage_min: Option<LocalUsage> = None;
    let mut usage_max: Option<LocalUsage> = None;
    let mut bit_offsets = [0u16; 256];
    let mut x_fields: [u8; 256] = [0; 256];
    let mut x_contacts = 0u8;
    let mut contact_count_max = 0i32;
    let mut has_contact_id = false;
    let mut has_contact_count = false;
    let mut kind: Option<Kind> = None;
    let mut depth = 0usize;
    let mut app_depth = 0usize;
    let mut offset = 0usize;
    let mut saw_end = false;
    while offset < bytes.len() {
        let prefix = bytes[offset];
        offset += 1;
        if prefix == 0xFE {
            // Long item: one data-size byte, one tag byte, then the payload.
            if offset + 2 > bytes.len() {
                return None;
            }
            let size = bytes[offset] as usize;
            offset += 2;
            if offset + size > bytes.len() {
                return None;
            }
            offset += size;
            continue;
        }
        let size = match prefix & 0x03 {
            3 => 4,
            other => other as usize,
        };
        if offset + size > bytes.len() {
            return None;
        }
        let data = &bytes[offset..offset + size];
        let tag = prefix >> 4;
        let item_type = (prefix >> 2) & 0x03;
        offset += size;
        match item_type {
            2 => match tag {
                0 => {
                    let value = read_item_value(data, size, false) as u32;
                    if let Some(entry) = local.get_mut(local_len) {
                        entry.usage = (value & 0xFFFF) as u16;
                        entry.page = if size >= 4 {
                            ((value >> 16) & 0xFFFF) as u16
                        } else {
                            usage_page
                        };
                        local_len += 1;
                    }
                }
                1 => {
                    let value = read_item_value(data, size, false) as u32;
                    usage_min = Some(LocalUsage {
                        usage: (value & 0xFFFF) as u16,
                        page: if size >= 4 { ((value >> 16) & 0xFFFF) as u16 } else { usage_page },
                    });
                }
                2 => {
                    let value = read_item_value(data, size, false) as u32;
                    usage_max = Some(LocalUsage {
                        usage: (value & 0xFFFF) as u16,
                        page: if size >= 4 { ((value >> 16) & 0xFFFF) as u16 } else { usage_page },
                    });
                }
                _ => {}
            },
            1 => match tag {
                0 => usage_page = read_item_value(data, size, false) as u16,
                1 => logical_min = read_item_value(data, size, true),
                2 => logical_max = read_item_value(data, size, true),
                7 => report_size = read_item_value(data, size, false).clamp(0, 32) as u8,
                8 => {
                    report_id = read_item_value(data, size, false) as u8;
                    if report_id != 0 {
                        uses_ids = true;
                    }
                }
                9 => {
                    report_count = read_item_value(data, size, false).clamp(0, 4096) as u16;
                }
                _ => {}
            },
            0 => match tag {
                10 => {
                    // Collection. An application collection names the device.
                    depth += 1;
                    if size >= 1 && data[0] == 0x01 && app_depth == 0 {
                        let chosen = if let Some(entry) = local.first() {
                            Some(*entry)
                        } else if let (Some(min), Some(max)) = (usage_min, usage_max) {
                            if min.usage == max.usage {
                                Some(min)
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(entry) = chosen {
                            if app_kind(entry.page, entry.usage) == Some(Kind::Touch) {
                                kind = Some(Kind::Touch);
                                app_depth = depth;
                            } else if app_kind(entry.page, entry.usage).is_some() {
                                kind = Some(Kind::Mouse { absolute: false });
                                app_depth = depth;
                            }
                        }
                    }
                    local_len = 0;
                    usage_min = None;
                    usage_max = None;
                }
                12 => {
                    // End Collection.
                    if depth == 0 {
                        return None;
                    }
                    if depth == app_depth {
                        saw_end = true;
                    }
                    depth -= 1;
                    local_len = 0;
                    usage_min = None;
                    usage_max = None;
                }
                8 => {
                    // Input.
                    let flags = if size >= 1 { data[0] } else { 0 };
                    let constant = flags & 0x01 != 0;
                    let relative = flags & 0x04 != 0;
                    let count = report_count as usize;
                    let mut min_usage = usage_min;
                    let mut range_index = 0u16;
                    for index in 0..count {
                        let usage = if local_len > 0 {
                            local[index.min(local_len - 1)]
                        } else if let (Some(min), Some(max)) = (usage_min, usage_max) {
                            let total = (max.usage.saturating_sub(min.usage)) as u32;
                            let chosen = min.usage.saturating_add((range_index as u32).min(total) as u16);
                            range_index = range_index.saturating_add(1);
                            LocalUsage { page: min.page, usage: chosen }
                        } else if let Some(min) = min_usage.take() {
                            min
                        } else {
                            LocalUsage { page: usage_page, usage: 0 }
                        };
                        let id = report_id as usize;
                        let advance = report_size as u16;
                        if !constant && kind.is_some() && relevant(kind, usage.page, usage.usage) {
                            if layout.field_count < MAX_FIELDS && report_size > 0 {
                                let field = Field {
                                    report_id,
                                    bit_offset: bit_offsets[id],
                                    size: report_size,
                                    usage_page: usage.page,
                                    usage: usage.usage,
                                    logical_min,
                                    logical_max,
                                    relative,
                                };
                                layout.fields[layout.field_count] = field;
                                layout.field_count += 1;
                                if kind == Some(Kind::Touch) {
                                    if usage.usage == 0x30 {
                                        x_fields[id] = x_fields[id].saturating_add(1);
                                        x_contacts = x_contacts.max(x_fields[id]);
                                    } else if usage.usage == 0x51 {
                                        has_contact_id = true;
                                    } else if usage.usage == 0x54 {
                                        has_contact_count = true;
                                        contact_count_max = contact_count_max.max(logical_max);
                                    }
                                }
                            }
                        }
                        let next = bit_offsets[id].saturating_add(advance.saturating_mul(1));
                        bit_offsets[id] = next;
                        if next > layout.max_input_bits {
                            layout.max_input_bits = next;
                        }
                    }
                    local_len = 0;
                    usage_min = None;
                    usage_max = None;
                }
                _ => {
                    // Output, Feature and other main items do not describe input.
                    local_len = 0;
                    usage_min = None;
                    usage_max = None;
                }
            },
            _ => {}
        }
    }
    if !saw_end && depth != 0 {
        return None;
    }
    let kind = kind?;
    layout.kind = kind;
    layout.uses_ids = uses_ids;
    layout.valid = layout.field_count > 0;
    let mut first_x = true;
    let mut first_y = true;
    for field in layout.fields[..layout.field_count].iter() {
        if field.usage_page == 0x01 && field.usage == 0x30 && first_x {
            layout.x_min = field.logical_min;
            layout.x_max = field.logical_max;
            layout.has_x = true;
            first_x = false;
        }
        if field.usage_page == 0x01 && field.usage == 0x31 && first_y {
            layout.y_min = field.logical_min;
            layout.y_max = field.logical_max;
            layout.has_y = true;
            first_y = false;
        }
    }
    if matches!(kind, Kind::Mouse { .. }) {
        let relative = layout.fields[..layout.field_count]
            .iter()
            .any(|field| field.usage == 0x30 && field.relative || field.logical_min < 0);
        let absolute = !relative && layout.has_x && layout.x_max > layout.x_min;
        layout.kind = Kind::Mouse { absolute };
    } else {
        let contacts = x_contacts.max(contact_count_max.clamp(0, MAX_CONTACTS as i32) as u8);
        layout.max_contacts = contacts.min(MAX_CONTACTS as u8);
        layout.multi_touch = layout.has_x
            && layout.has_y
            && layout.x_max > layout.x_min
            && layout.y_max > layout.y_min
            && has_contact_id
            && has_contact_count
            && layout.max_contacts >= 3;
    }
    if layout.valid { Some(layout) } else { None }
}

fn read_bits(bytes: &[u8], bit_offset: usize, size: usize) -> Option<u32> {
    if size == 0 || size > 32 {
        return None;
    }
    let end = bit_offset.checked_add(size)?;
    if end > bytes.len() * 8 {
        return None;
    }
    let mut value = 0u32;
    let mut index = 0usize;
    while index < size {
        let bit = bit_offset + index;
        let byte = bytes[bit / 8];
        if byte & (1 << (bit % 8)) != 0 {
            value |= 1u32 << index;
        }
        index += 1;
    }
    Some(value)
}

fn field_value(bytes: &[u8], base_bits: usize, field: &Field) -> Option<i32> {
    if field.size == 0 || field.size > 32 {
        return None;
    }
    let raw = read_bits(bytes, base_bits + field.bit_offset as usize, field.size as usize)?;
    if field.logical_min < 0 && field.size < 32 {
        let sign = 1u32 << (field.size as u32 - 1);
        if raw & sign != 0 {
            let masked = raw | !((1u32 << field.size as u32) - 1);
            return Some(masked as i32);
        }
    }
    Some(raw as i32)
}

/// Decode one input report using its layout. `report` starts with the report
/// id byte when the layout uses report ids.
pub fn decode(layout: &ReportLayout, report: &[u8]) -> Option<Decoded> {
    if !layout.valid {
        return None;
    }
    let (report_id, base_bits) = if layout.uses_ids {
        if report.is_empty() {
            return None;
        }
        (report[0], 8usize)
    } else {
        (0u8, 0usize)
    };
    let mut max_end = 0usize;
    for field in layout.fields[..layout.field_count].iter() {
        if field.report_id == report_id {
            let end = field.bit_offset as usize + field.size as usize;
            if end > max_end { max_end = end; }
        }
    }
    if report.len() * 8 < base_bits + max_end {
        return None;
    }
    match layout.kind {
        Kind::Mouse { absolute } => {
            let mut buttons = 0u8;
            let mut x = 0i32;
            let mut y = 0i32;
            let mut wheel = 0i32;
            let mut seen_x = false;
            let mut seen_y = false;
            let mut seen_wheel = false;
            let mut any = false;
            for field in layout.fields[..layout.field_count].iter() {
                if field.report_id != report_id {
                    continue;
                }
                let value = match field_value(report, base_bits, field) {
                    Some(value) => value,
                    None => continue,
                };
                if field.usage_page == 0x09 && (1..=8).contains(&field.usage) {
                    if value != 0 {
                        buttons |= 1 << (field.usage - 1);
                    }
                    any = true;
                } else if field.usage_page == 0x01 && field.usage == 0x30 && !seen_x {
                    x = value;
                    seen_x = true;
                    any = true;
                } else if field.usage_page == 0x01 && field.usage == 0x31 && !seen_y {
                    y = value;
                    seen_y = true;
                    any = true;
                } else if field.usage_page == 0x01 && field.usage == 0x38 && !seen_wheel {
                    wheel = value;
                    seen_wheel = true;
                    any = true;
                }
            }
            if !any { return None; }
            Some(Decoded::Mouse { buttons, x, y, wheel, absolute })
        }
        Kind::Touch => {
            let mut xs = [0i32; MAX_CONTACTS];
            let mut ys = [0i32; MAX_CONTACTS];
            let mut tips = [true; MAX_CONTACTS];
            let mut ids = [0u8; MAX_CONTACTS];
            let mut seen_tip = [false; MAX_CONTACTS];
            let mut seen_id = [false; MAX_CONTACTS];
            let mut x_len = 0usize;
            let mut y_len = 0usize;
            let mut tip_len = 0usize;
            let mut id_len = 0usize;
            let mut reported_count: Option<u8> = None;
            for field in layout.fields[..layout.field_count].iter() {
                if field.report_id != report_id {
                    continue;
                }
                let value = match field_value(report, base_bits, field) {
                    Some(value) => value,
                    None => continue,
                };
                match field.usage {
                    0x30 => {
                        if x_len < MAX_CONTACTS { xs[x_len] = value; x_len += 1; }
                    }
                    0x31 => {
                        if y_len < MAX_CONTACTS { ys[y_len] = value; y_len += 1; }
                    }
                    0x42 => {
                        if tip_len < MAX_CONTACTS {
                            tips[tip_len] = value != 0;
                            seen_tip[tip_len] = true;
                            tip_len += 1;
                        }
                    }
                    0x51 => {
                        if id_len < MAX_CONTACTS {
                            ids[id_len] = (value & 0xFF) as u8;
                            seen_id[id_len] = true;
                            id_len += 1;
                        }
                    }
                    0x54 => {
                        reported_count = Some(value.clamp(0, 255) as u8);
                    }
                    _ => {}
                }
            }
            let mut frame = TouchFrame::EMPTY;
            let contacts = x_len.min(MAX_CONTACTS).max(y_len.min(MAX_CONTACTS));
            if contacts == 0 {
                frame.count = reported_count.unwrap_or(0);
                return Some(Decoded::Touch(frame));
            }
            let len = contacts.min(MAX_CONTACTS);
            for index in 0..len {
                frame.contacts[index] = TouchContact {
                    id: if seen_id[index] { ids[index] } else { index as u8 },
                    down: if seen_tip[index] { tips[index] } else { true },
                    x: xs[index],
                    y: ys[index],
                };
            }
            frame.len = len;
            let down = frame.contacts[..len].iter().filter(|c| c.down).count() as u8;
            frame.count = reported_count.unwrap_or(down);
            Some(Decoded::Touch(frame))
        }
    }
}
