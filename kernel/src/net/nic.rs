//! ANGEL NET NIC — PCI ID registry, driver selection and MAC helpers.
//!
//! One small table maps a wired Ethernet PCI function (class `02/00`) to the
//! driver that owns it: legacy Intel e1000, Intel e1000e (82574L and the
//! ICH/PCH/I217/I218/I219 families) or Realtek r8169 (RTL8168/8111 and
//! relatives). The table and the MAC helpers are pure code with no crate
//! dependencies, so the host test in `tests/net_drivers.rs` compiles this file
//! directly and checks it without a device.

pub const VENDOR_INTEL: u16 = 0x8086;
pub const VENDOR_REALTEK: u16 = 0x10EC;

/// Driver family selected for a supported PCI device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriverKind {
    /// Intel 82540/82544/82545 (the controller QEMU calls `e1000`).
    E1000,
    /// Intel e1000e: 82571/82572/82573/82574/82583, 82566/82567, 82577/82578,
    /// 82579, I217, I218 and I219. Uses the e1000 register layout with the
    /// e1000e power-on, MAC and link rules.
    E1000E,
    /// Realtek RTL8168/8111/8101/8125 family (the `r8169` driver family).
    R8169,
}

impl DriverKind {
    pub const fn name(self) -> &'static str {
        match self {
            DriverKind::E1000 => "e1000",
            DriverKind::E1000E => "e1000e",
            DriverKind::R8169 => "r8169",
        }
    }
}

/// One supported PCI function: vendor, device ID, owning driver and the model
/// text shown in the boot log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct NicEntry {
    pub vendor: u16,
    pub device: u16,
    pub driver: DriverKind,
    pub name: &'static str,
}

const fn nic(vendor: u16, device: u16, driver: DriverKind, name: &'static str) -> NicEntry {
    NicEntry {
        vendor,
        device,
        driver,
        name,
    }
}

const E1000: DriverKind = DriverKind::E1000;
const E1000E: DriverKind = DriverKind::E1000E;
const R8169: DriverKind = DriverKind::R8169;

/// Supported controller IDs, ordered by driver family. Descriptor and register
/// code for each family lives in `e1000_ring.rs` (shared by e1000/e1000e) and
/// `r8169_core.rs`.
#[rustfmt::skip]
pub const NIC_TABLE: &[NicEntry] = &[
    // --- Intel e1000 (82540/82544/82545; QEMU `e1000`) ----------------------
    nic(VENDOR_INTEL, 0x100E, E1000, "82540EM"),
    nic(VENDOR_INTEL, 0x100F, E1000, "82545EM"),
    nic(VENDOR_INTEL, 0x100C, E1000, "82544GC"),

    // --- Intel e1000e: 82571/82572/82573/82574/82583 ------------------------
    nic(VENDOR_INTEL, 0x105E, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x105F, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x1060, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x10A4, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x10D5, E1000E, "82571PT"),
    nic(VENDOR_INTEL, 0x10A5, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x10BC, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x10D9, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x10DA, E1000E, "82571EB"),
    nic(VENDOR_INTEL, 0x107D, E1000E, "82572EI"),
    nic(VENDOR_INTEL, 0x107E, E1000E, "82572EI"),
    nic(VENDOR_INTEL, 0x107F, E1000E, "82572EI"),
    nic(VENDOR_INTEL, 0x10B9, E1000E, "82572EI"),
    nic(VENDOR_INTEL, 0x108B, E1000E, "82573E"),
    nic(VENDOR_INTEL, 0x108C, E1000E, "82573E"),
    nic(VENDOR_INTEL, 0x109A, E1000E, "82573L"),
    nic(VENDOR_INTEL, 0x10D3, E1000E, "82574L"),
    nic(VENDOR_INTEL, 0x10F6, E1000E, "82574LA"),
    nic(VENDOR_INTEL, 0x150C, E1000E, "82583V"),
    nic(VENDOR_INTEL, 0x1096, E1000E, "80003ES2LAN"),
    nic(VENDOR_INTEL, 0x1098, E1000E, "80003ES2LAN"),
    nic(VENDOR_INTEL, 0x10BA, E1000E, "80003ES2LAN"),
    nic(VENDOR_INTEL, 0x10BB, E1000E, "80003ES2LAN"),

    // --- Intel e1000e: ICH8/9/10 82566/82567 ---------------------------------
    nic(VENDOR_INTEL, 0x1049, E1000E, "82566MM"),
    nic(VENDOR_INTEL, 0x104A, E1000E, "82566DM"),
    nic(VENDOR_INTEL, 0x104B, E1000E, "82566DC"),
    nic(VENDOR_INTEL, 0x104C, E1000E, "82562V"),
    nic(VENDOR_INTEL, 0x104D, E1000E, "82566MC"),
    nic(VENDOR_INTEL, 0x10C4, E1000E, "82562GT"),
    nic(VENDOR_INTEL, 0x10C5, E1000E, "82562G"),
    nic(VENDOR_INTEL, 0x1501, E1000E, "82567V"),
    nic(VENDOR_INTEL, 0x10BD, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10E5, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10F5, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10BF, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10CB, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x294C, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10C0, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10C2, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10C3, E1000E, "82567"),
    nic(VENDOR_INTEL, 0x10CC, E1000E, "82567LM"),
    nic(VENDOR_INTEL, 0x10CD, E1000E, "82567LF"),
    nic(VENDOR_INTEL, 0x10CE, E1000E, "82567V"),
    nic(VENDOR_INTEL, 0x10DE, E1000E, "82567LM"),
    nic(VENDOR_INTEL, 0x10DF, E1000E, "82567LF"),
    nic(VENDOR_INTEL, 0x1525, E1000E, "82567V"),

    // --- Intel e1000e: PCH 82577/82578/82579, I217, I218 ---------------------
    nic(VENDOR_INTEL, 0x10EA, E1000E, "82577LM"),
    nic(VENDOR_INTEL, 0x10EB, E1000E, "82577LC"),
    nic(VENDOR_INTEL, 0x10EF, E1000E, "82578DM"),
    nic(VENDOR_INTEL, 0x10F0, E1000E, "82578DC"),
    nic(VENDOR_INTEL, 0x1502, E1000E, "82579LM"),
    nic(VENDOR_INTEL, 0x1503, E1000E, "82579V"),
    nic(VENDOR_INTEL, 0x153A, E1000E, "I217-LM"),
    nic(VENDOR_INTEL, 0x153B, E1000E, "I217-V"),
    nic(VENDOR_INTEL, 0x155A, E1000E, "I218-LM"),
    nic(VENDOR_INTEL, 0x1559, E1000E, "I218-V"),
    nic(VENDOR_INTEL, 0x15A0, E1000E, "I218-LM"),
    nic(VENDOR_INTEL, 0x15A1, E1000E, "I218-V"),
    nic(VENDOR_INTEL, 0x15A2, E1000E, "I218-LM"),
    nic(VENDOR_INTEL, 0x15A3, E1000E, "I218-V"),

    // --- Intel e1000e: I219 (Skylake through newer PCH) ----------------------
    nic(VENDOR_INTEL, 0x156F, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x1570, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15B7, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15B8, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15B9, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15BB, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15BC, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15BD, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15BE, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15D6, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15D7, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15D8, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15DF, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15E0, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15E1, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15E2, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15E3, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0D4C, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0D4D, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x0D4E, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0D4F, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x0D53, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0D55, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15F4, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15F5, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15F9, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15FA, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x15FB, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x15FC, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x0DC5, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0DC6, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x0DC7, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x0DC8, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x1A1C, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x1A1D, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x1A1E, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x1A1F, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x550A, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x550B, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x550C, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x550D, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x550E, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x550F, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x5510, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x5511, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x57A0, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x57A1, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x57B3, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x57B4, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x57B7, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x57B8, E1000E, "I219-V"),
    nic(VENDOR_INTEL, 0x57B9, E1000E, "I219-LM"),
    nic(VENDOR_INTEL, 0x57BA, E1000E, "I219-V"),

    // --- Realtek r8169 family (RTL8168/8111, 810x, 8125) ---------------------
    nic(VENDOR_REALTEK, 0x8125, R8169, "RTL8125"),
    nic(VENDOR_REALTEK, 0x8126, R8169, "RTL8126"),
    nic(VENDOR_REALTEK, 0x8127, R8169, "RTL8127"),
    nic(VENDOR_REALTEK, 0x8129, R8169, "RTL8169"),
    nic(VENDOR_REALTEK, 0x8136, R8169, "RTL810xE"),
    nic(VENDOR_REALTEK, 0x8161, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x8162, R8169, "RTL8169"),
    nic(VENDOR_REALTEK, 0x8167, R8169, "RTL8169"),
    nic(VENDOR_REALTEK, 0x8168, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x8169, R8169, "RTL8169"),
    nic(VENDOR_REALTEK, 0x2502, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x2600, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x3000, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x5000, R8169, "RTL8168/8111"),
    nic(VENDOR_REALTEK, 0x0E10, R8169, "RTL8168/8111"),
];

/// Text name of the vendor, used in the boot log.
pub fn vendor_name(vendor: u16) -> &'static str {
    match vendor {
        VENDOR_INTEL => "Intel",
        VENDOR_REALTEK => "Realtek",
        _ => "PCI",
    }
}

/// Find the driver entry for one PCI function. Network controllers live in
/// class `0x02`, subclass `0x00` (Ethernet); anything else is refused even when
/// the vendor/device pair is in the table.
pub fn select(vendor: u16, device: u16, class: u8, subclass: u8) -> Option<NicEntry> {
    if class != 0x02 || subclass != 0x00 {
        return None;
    }
    NIC_TABLE
        .iter()
        .copied()
        .find(|entry| entry.vendor == vendor && entry.device == device)
}

/// Used only when a controller reports no usable factory address.
pub const FALLBACK_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

/// A usable unicast Ethernet address: not all zeros, not all ones and with the
/// multicast bit clear.
pub fn valid_mac(mac: &[u8; 6]) -> bool {
    *mac != [0; 6] && *mac != [0xFF; 6] && mac[0] & 0x01 == 0
}

/// Assemble the six address bytes from two little-endian dwords: the low word
/// holds bytes 0..3 (`RAL0`/`MAC0`) and the high word holds bytes 4..5
/// (`RAH0`/`MAC4`).
pub fn mac_from_words(low: u32, high: u32) -> [u8; 6] {
    [
        low as u8,
        (low >> 8) as u8,
        (low >> 16) as u8,
        (low >> 24) as u8,
        high as u8,
        (high >> 8) as u8,
    ]
}

/// Intel receive address register pair. `RAH.AV` (bit 31) tells whether the
/// firmware or EEPROM load wrote a valid address.
pub const RAH_AV: u32 = 1 << 31;

pub fn mac_from_ral_rah(low: u32, high: u32) -> Option<[u8; 6]> {
    if high & RAH_AV == 0 {
        return None;
    }
    let mac = mac_from_words(low, high);
    if valid_mac(&mac) {
        Some(mac)
    } else {
        None
    }
}

/// Realtek IDR0..5 byte registers assembled into an address.
pub fn mac_from_bytes(bytes: &[u8]) -> Option<[u8; 6]> {
    if bytes.len() < 6 {
        return None;
    }
    let mac = [bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5]];
    if valid_mac(&mac) {
        Some(mac)
    } else {
        None
    }
}

/// Realtek MAC address from the two IDR dwords (`MAC0` low and `MAC4` high).
/// The Realtek registers have no valid bit, so only the address check applies.
pub fn mac_from_idr(low: u32, high: u32) -> Option<[u8; 6]> {
    let mac = mac_from_words(low, high);
    if valid_mac(&mac) {
        Some(mac)
    } else {
        None
    }
}
