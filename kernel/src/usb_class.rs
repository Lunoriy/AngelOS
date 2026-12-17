//! ANGEL USB CLASS — descriptor parsing and the class decision per device.
//!
//! A configuration descriptor is walked once and turned into one
//! [`DeviceClass`]: a HID boot keyboard, a HID boot mouse, a HID report-protocol
//! pointer or touch digitizer (subclass 1, protocol 0), a mass-storage
//! interface with class 8, subclass 6, protocol 0x50, or unsupported. The
//! driver serves one interface per root port. HID wins when a composite device
//! carries both, and a storage interface is never treated as HID.
//!
//! This file needs no controller, so `tests/usb_hotplug.rs` compiles it into a
//! host binary unchanged.

/// One HID boot interface from a configuration descriptor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct HidInterface {
    pub config_value: u8,
    pub interface: u8,
    pub protocol: u8,
    pub endpoint: u8,
    pub max_packet: u16,
    pub interval: u8,
    /// wDescriptorLength of the HID class descriptor (report descriptor size).
    pub report_length: u16,
}

impl HidInterface {
    pub const EMPTY: HidInterface = HidInterface {
        config_value: 0,
        interface: 0,
        protocol: 0,
        endpoint: 0,
        max_packet: 0,
        interval: 0,
        report_length: 0,
    };
}

/// The HID boot protocols this driver decodes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Keyboard,
    Mouse,
    Report,
}

/// Walk a configuration descriptor for a HID boot interface.
///
/// Protocol 1 is the boot keyboard and protocol 2 is the boot mouse; a report
/// protocol interface (0) is left alone, because this driver decodes boot
/// reports only. A composite device keeps its keyboard interface and its mouse
/// interface is not used: one root port, one device, one role.
pub fn scan_configuration(bytes: &[u8]) -> Option<(HidInterface, Role)> {
    let mut config_value = 0u8;
    let mut current: Option<(u8, u8, u8)> = None; // number, subclass bits, protocol
    let mut current_report_length = 0u16;
    let mut keyboard = HidInterface::EMPTY;
    let mut mouse = HidInterface::EMPTY;
    let mut report = HidInterface::EMPTY;
    let mut found_keyboard = false;
    let mut found_mouse = false;
    let mut found_report = false;
    let mut offset = 0usize;
    while offset + 2 <= bytes.len() {
        let length = bytes[offset] as usize;
        let kind = bytes[offset + 1];
        if length < 2 || offset + length > bytes.len() {
            break;
        }
        match kind {
            2 if length >= 9 => config_value = bytes[offset + 5],
            4 if length >= 9 => {
                let number = bytes[offset + 2];
                let class = bytes[offset + 5];
                let subclass = bytes[offset + 6];
                let protocol = bytes[offset + 7];
                current_report_length = 0;
                current = if class == 0x03 {
                    Some((number, subclass, protocol))
                } else {
                    None
                };
            }
            0x21 if length >= 9 => {
                if current.is_some() {
                    current_report_length =
                        (bytes[offset + 7] as u16) | ((bytes[offset + 8] as u16) << 8);
                }
            }
            5 if length >= 7 => {
                if let Some((number, subclass, protocol)) = current {
                    let address = bytes[offset + 2];
                    let attributes = bytes[offset + 3];
                    if address & 0x80 != 0 && attributes & 0x03 == 0x03 {
                        let entry = HidInterface {
                            config_value,
                            interface: number,
                            protocol,
                            endpoint: address,
                            max_packet: (bytes[offset + 4] as u16)
                                | ((bytes[offset + 5] as u16) << 8),
                            interval: bytes[offset + 6],
                            report_length: current_report_length,
                        };
                        if subclass == 0x01 && protocol == 0x01 && !found_keyboard {
                            keyboard = entry;
                            found_keyboard = true;
                        } else if subclass == 0x01 && protocol == 0x02 && !found_mouse {
                            mouse = entry;
                            found_mouse = true;
                        } else if (subclass == 0x01 || subclass == 0x00) && protocol == 0x00 && !found_report {
                            report = entry;
                            found_report = true;
                        }
                    }
                }
            }
            _ => {}
        }
        offset += length;
    }
    if found_keyboard {
        Some((keyboard, Role::Keyboard))
    } else if found_mouse {
        Some((mouse, Role::Mouse))
    } else if found_report {
        Some((report, Role::Report))
    } else {
        None
    }
}

/// A mass-storage interface with one bulk IN and one bulk OUT endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MscInterface {
    pub config_value: u8,
    pub interface: u8,
    pub in_address: u8,
    pub in_max_packet: u16,
    pub out_address: u8,
    pub out_max_packet: u16,
}

impl MscInterface {
    /// Bulk packets are 512 bytes at high speed and at super speed, and up to
    /// 64 bytes at full speed. A descriptor that says zero is treated as the
    /// smallest value the speed allows.
    pub fn packet(&self, speed: u8) -> (u16, u16) {
        let default: u16 = if speed >= 3 { 512 } else { 64 };
        (
            if self.in_max_packet == 0 {
                default
            } else {
                self.in_max_packet
            },
            if self.out_max_packet == 0 {
                default
            } else {
                self.out_max_packet
            },
        )
    }
}

/// Walk a configuration descriptor for a mass-storage interface: class 8,
/// subclass 6, protocol 0x50, with one bulk IN and one bulk OUT endpoint. Any
/// other interface resets the candidate, so an endpoint only counts for the
/// interface that declared it.
pub fn scan_storage(bytes: &[u8]) -> Option<MscInterface> {
    let mut config_value = 0u8;
    let mut inside = false;
    let mut candidate = MscInterface {
        config_value: 0,
        interface: 0,
        in_address: 0,
        in_max_packet: 0,
        out_address: 0,
        out_max_packet: 0,
    };
    let mut offset = 0usize;
    while offset + 2 <= bytes.len() {
        let length = bytes[offset] as usize;
        let kind = bytes[offset + 1];
        if length < 2 || offset + length > bytes.len() {
            break;
        }
        match kind {
            2 if length >= 9 => {
                config_value = bytes[offset + 5];
                inside = false;
            }
            4 if length >= 9 => {
                inside = bytes[offset + 5] == 0x08
                    && bytes[offset + 6] == 0x06
                    && bytes[offset + 7] == 0x50;
                if inside {
                    candidate = MscInterface {
                        config_value,
                        interface: bytes[offset + 2],
                        in_address: 0,
                        in_max_packet: 0,
                        out_address: 0,
                        out_max_packet: 0,
                    };
                }
            }
            5 if length >= 7 && inside => {
                let address = bytes[offset + 2];
                let attributes = bytes[offset + 3] & 0x03;
                let packet = (bytes[offset + 4] as u16) | ((bytes[offset + 5] as u16) << 8);
                if attributes == 0x02 {
                    if address & 0x80 != 0 && candidate.in_address == 0 {
                        candidate.in_address = address;
                        candidate.in_max_packet = packet;
                    } else if address & 0x80 == 0 && candidate.out_address == 0 {
                        candidate.out_address = address;
                        candidate.out_max_packet = packet;
                    }
                }
            }
            _ => {}
        }
        offset += length;
    }
    if candidate.in_address != 0 && candidate.out_address != 0 && candidate.config_value != 0 {
        Some(candidate)
    } else {
        None
    }
}

/// What one device on a root port turned out to be.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceClass {
    Keyboard(HidInterface),
    Mouse(HidInterface),
    Report(HidInterface),
    Storage(MscInterface),
    Unsupported,
}

/// Decide the class of one device from its configuration descriptor bytes.
/// A HID boot keyboard or mouse wins over a storage interface on the same
/// composite device; a device with no interface this driver serves is
/// [`DeviceClass::Unsupported`].
pub fn classify(bytes: &[u8]) -> DeviceClass {
    if let Some((interface, role)) = scan_configuration(bytes) {
        return match role {
            Role::Keyboard => DeviceClass::Keyboard(interface),
            Role::Mouse => DeviceClass::Mouse(interface),
            Role::Report => DeviceClass::Report(interface),
        };
    }
    match scan_storage(bytes) {
        Some(interface) => DeviceClass::Storage(interface),
        None => DeviceClass::Unsupported,
    }
}
