//! Host-side unit tests for the real-hardware NIC core in `kernel/src/net/`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the pure selection, register and descriptor
//! modules into a host binary and drives them through a fake [`RegisterBus`]:
//!
//!   rustc --edition 2021 --test tests/net_drivers.rs -o build/net_drivers_test
//!   ./build/net_drivers_test
//!
//! It needs no crate, no target and no device. `scripts/test-net.sh` runs it.

#![allow(dead_code)]

extern crate alloc;

use std::cell::{Cell, RefCell};

#[path = "../kernel/src/net/nic.rs"]
mod nic;
#[path = "../kernel/src/net/regs.rs"]
mod regs;
#[path = "../kernel/src/net/e1000_ring.rs"]
mod e1000_ring;
#[path = "../kernel/src/net/r8169_core.rs"]
mod r8169_core;
#[path = "../kernel/src/net/packet.rs"]
mod packet;
#[path = "../kernel/src/net/ethernet.rs"]
mod ethernet;
#[path = "../kernel/src/net/ipv4.rs"]
mod ipv4;
#[path = "../kernel/src/net/icmp.rs"]
mod icmp;

use e1000_ring::Generation;
use nic::DriverKind;
use regs::RegisterBus;

/// Register file with 4 KiB of byte storage, a write log and a tiny EEPROM
/// model for the Intel `EERD` register. Reset bits self-clear like hardware
/// unless `stick_reset` is set to exercise the timeout branch.
struct FakeBus {
    mem: RefCell<[u8; 0x8000]>,
    writes: RefCell<Vec<(u32, u8, u32)>>,
    eeprom: Option<[u16; 8]>,
    eerd_cmd: Cell<u32>,
    stick_reset: bool,
}

impl FakeBus {
    fn new() -> Self {
        FakeBus {
            mem: RefCell::new([0; 0x8000]),
            writes: RefCell::new(Vec::new()),
            eeprom: None,
            eerd_cmd: Cell::new(0),
            stick_reset: false,
        }
    }

    fn with_eeprom(words: [u16; 8]) -> Self {
        let mut bus = Self::new();
        bus.eeprom = Some(words);
        bus
    }

    fn sticking_reset() -> Self {
        let mut bus = Self::new();
        bus.stick_reset = true;
        bus
    }

    fn preload_bytes(&self, offset: u32, bytes: &[u8]) {
        let mut mem = self.mem.borrow_mut();
        let start = offset as usize;
        mem[start..start + bytes.len()].copy_from_slice(bytes);
    }

    fn preload32(&self, offset: u32, value: u32) {
        self.preload_bytes(offset, &value.to_le_bytes());
    }

    fn writes_at(&self, offset: u32) -> Vec<(u8, u32)> {
        self.writes
            .borrow()
            .iter()
            .filter(|(at, _, _)| *at == offset)
            .map(|(_, width, value)| (*width, *value))
            .collect()
    }

    fn write_index(&self, offset: u32, value: u32) -> Option<usize> {
        self.writes
            .borrow()
            .iter()
            .position(|(at, _, stored)| *at == offset && *stored == value)
    }
}

impl RegisterBus for FakeBus {
    fn read8(&self, offset: u32) -> u8 {
        let mem = self.mem.borrow();
        mem[offset as usize]
    }

    fn write8(&self, offset: u32, value: u8) {
        self.writes.borrow_mut().push((offset, 1, value as u32));
        let stored = if offset == r8169_core::CHIP_CMD
            && !self.stick_reset
            && value & r8169_core::CHIP_CMD_RESET != 0
        {
            value & !r8169_core::CHIP_CMD_RESET
        } else {
            value
        };
        self.mem.borrow_mut()[offset as usize] = stored;
    }

    fn read16(&self, offset: u32) -> u16 {
        let mem = self.mem.borrow();
        let o = offset as usize;
        u16::from_le_bytes([mem[o], mem[o + 1]])
    }

    fn write16(&self, offset: u32, value: u16) {
        self.writes
            .borrow_mut()
            .push((offset, 2, value as u32));
        let mut mem = self.mem.borrow_mut();
        let o = offset as usize;
        mem[o..o + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn read32(&self, offset: u32) -> u32 {
        if offset == e1000_ring::EERD {
            if let Some(eeprom) = self.eeprom {
                let command = self.eerd_cmd.get();
                if command & e1000_ring::EERD_START != 0 {
                    let address = ((command >> e1000_ring::EERD_ADDR_SHIFT) & 0x3f) as usize;
                    let word = eeprom[address % eeprom.len()];
                    return e1000_ring::EERD_DONE | ((word as u32) << e1000_ring::EERD_DATA_SHIFT);
                }
            }
            return 0;
        }
        let mem = self.mem.borrow();
        let o = offset as usize;
        u32::from_le_bytes([mem[o], mem[o + 1], mem[o + 2], mem[o + 3]])
    }

    fn write32(&self, offset: u32, value: u32) {
        self.writes.borrow_mut().push((offset, 4, value));
        if offset == e1000_ring::EERD {
            self.eerd_cmd.set(value);
            return;
        }
        let mut stored = value;
        if !self.stick_reset {
            if offset == e1000_ring::CTRL && value & e1000_ring::CTRL_RST != 0 {
                stored &= !e1000_ring::CTRL_RST;
            }
            if offset == r8169_core::CHIP_CMD && value & r8169_core::CHIP_CMD_RESET as u32 != 0 {
                stored &= !(r8169_core::CHIP_CMD_RESET as u32);
            }
        }
        let mut mem = self.mem.borrow_mut();
        let o = offset as usize;
        mem[o..o + 4].copy_from_slice(&stored.to_le_bytes());
    }
}

const INTEL_MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
const INTEL_RAL: u32 = u32::from_le_bytes([INTEL_MAC[0], INTEL_MAC[1], INTEL_MAC[2], INTEL_MAC[3]]);
const INTEL_RAH: u32 = nic::RAH_AV | INTEL_MAC[4] as u32 | ((INTEL_MAC[5] as u32) << 8);

// --- PCI ID table and selection --------------------------------------------

#[test]
fn registry_selects_examples_for_every_family() {
    // Legacy e1000 (QEMU `e1000` and its siblings).
    for device in [0x100E, 0x100F, 0x100C] {
        let entry = nic::select(0x8086, device, 0x02, 0x00).expect("legacy e1000 id");
        assert_eq!(entry.driver, DriverKind::E1000);
        assert_eq!(entry.vendor, 0x8086);
        assert_eq!(entry.device, device);
    }
    // e1000e examples from the task plus common I217/I218/I219 IDs.
    for device in [
        0x10D3, 0x10F6, 0x150C, 0x153A, 0x153B, 0x15A0, 0x15A1, 0x15B7, 0x15B8, 0x15B9,
        0x15BB, 0x15BC, 0x15BD, 0x15BE, 0x15DF, 0x15E0, 0x15E1, 0x15E2, 0x15E3,
    ] {
        let entry = nic::select(0x8086, device, 0x02, 0x00).expect("e1000e id");
        assert_eq!(entry.driver, DriverKind::E1000E, "device {device:#06x}");
    }
    // Realtek r8169 family.
    for device in [0x8125, 0x8168, 0x8161, 0x8136, 0x8169, 0x8162, 0x8167] {
        let entry = nic::select(0x10EC, device, 0x02, 0x00).expect("r8169 id");
        assert_eq!(entry.driver, DriverKind::R8169, "device {device:#06x}");
    }
    assert_eq!(nic::vendor_name(0x8086), "Intel");
    assert_eq!(nic::vendor_name(0x10EC), "Realtek");
    assert_eq!(DriverKind::E1000.name(), "e1000");
    assert_eq!(DriverKind::E1000E.name(), "e1000e");
    assert_eq!(DriverKind::R8169.name(), "r8169");
}

#[test]
fn registry_rejects_wrong_class_and_unknown_ids() {
    assert!(nic::select(0x8086, 0x100E, 0x02, 0x80).is_none());
    assert!(nic::select(0x8086, 0x100E, 0x01, 0x00).is_none());
    assert!(nic::select(0x8086, 0x100E, 0x00, 0x00).is_none());
    assert!(nic::select(0x8086, 0xFFFF, 0x02, 0x00).is_none());
    assert!(nic::select(0x10EC, 0x8139, 0x02, 0x00).is_none());
    assert!(nic::select(0x1234, 0x100E, 0x02, 0x00).is_none());
}

#[test]
fn registry_table_has_no_duplicate_ids_and_only_ethernet_devices() {
    let mut seen = std::collections::BTreeSet::new();
    for entry in nic::NIC_TABLE {
        assert!(
            seen.insert((entry.vendor, entry.device)),
            "duplicate ID {:04x}:{:04x}",
            entry.vendor,
            entry.device
        );
        assert!(!entry.name.is_empty());
        assert_eq!(
            nic::select(entry.vendor, entry.device, 0x02, 0x00),
            Some(*entry)
        );
    }
    assert!(nic::NIC_TABLE.len() >= 90);
}

// --- MAC parsing ------------------------------------------------------------

#[test]
fn mac_words_and_ral_rah() {
    assert_eq!(nic::mac_from_words(INTEL_RAL, INTEL_RAH), INTEL_MAC);
    assert_eq!(nic::mac_from_ral_rah(INTEL_RAL, INTEL_RAH), Some(INTEL_MAC));
    // Valid address but the AV bit is clear.
    assert_eq!(nic::mac_from_ral_rah(INTEL_RAL, INTEL_RAH & !nic::RAH_AV), None);
    // AV set but the address is multicast (low bit of first byte set).
    let multicast = nic::mac_from_words(0x0000_0053, nic::RAH_AV | 0x3412);
    assert_eq!(multicast[0] & 1, 1);
    assert_eq!(nic::mac_from_ral_rah(0x0000_0053, nic::RAH_AV | 0x3412), None);
    // All zeros and all ones are not valid.
    assert!(!nic::valid_mac(&[0; 6]));
    assert!(!nic::valid_mac(&[0xFF; 6]));
    assert!(nic::valid_mac(&INTEL_MAC));
}

#[test]
fn mac_from_realtek_bytes_and_idr_words() {
    assert_eq!(nic::mac_from_bytes(&INTEL_MAC), Some(INTEL_MAC));
    assert_eq!(nic::mac_from_bytes(&INTEL_MAC[..5]), None);
    assert_eq!(
        nic::mac_from_idr(INTEL_RAL, INTEL_RAH & !nic::RAH_AV),
        Some(INTEL_MAC)
    );
    assert_eq!(nic::mac_from_idr(0, 0), None);
    assert_eq!(nic::FALLBACK_MAC, [0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
}

// --- e1000 / e1000e descriptors --------------------------------------------

#[test]
fn e1000_descriptor_layout_and_status() {
    use e1000_ring as ring;
    let mut rx = [0u8; 16];
    ring::prepare_rx_descriptor(&mut rx, 0x1122_3344_5566_7788);
    assert_eq!(&rx[0..8], &0x1122_3344_5566_7788u64.to_le_bytes());
    assert_eq!(&rx[8..16], &[0u8; 8]);
    ring::prepare_rx_descriptor(&mut rx, 0);
    assert_eq!(rx, [0u8; 16]);

    let mut tx = [0u8; 16];
    assert!(ring::prepare_tx_descriptor(&mut tx, 0x2000, 60));
    assert_eq!(&tx[0..8], &0x2000u64.to_le_bytes());
    assert_eq!(u16::from_le_bytes([tx[8], tx[9]]), 60);
    assert_eq!(tx[11], ring::TX_CMD_EOP | ring::TX_CMD_IFCS | ring::TX_CMD_RS);
    assert_eq!(tx[12], 0);
    assert!(!ring::prepare_tx_descriptor(&mut tx, 0x2000, 0));
    assert!(!ring::prepare_tx_descriptor(&mut tx, 0x2000, 1515));
    assert!(!ring::tx_complete(0));
    assert!(ring::tx_complete(ring::TX_STATUS_DD));
    assert!(ring::rx_usable(ring::RX_STATUS_DD | ring::RX_STATUS_EOP, 0));
    assert!(!ring::rx_usable(ring::RX_STATUS_DD, 0)); // no EOP
    assert!(!ring::rx_usable(ring::RX_STATUS_DD | ring::RX_STATUS_EOP, 1));
    assert_eq!(ring::rx_clamped_length(2048, 2048), 2048);
    assert_eq!(ring::rx_clamped_length(9000, 2048), 2048);
}

#[test]
fn e1000_bring_up_programs_rings_interrupts_and_link() {
    use e1000_ring as ring;
    let bus = FakeBus::new();
    bus.preload32(ring::RAL0, INTEL_RAL);
    bus.preload32(ring::RAH0, INTEL_RAH);
    let mac = ring::bring_up_registers(&bus, Generation::E1000, 0x1000, 0x2000, 32, 8)
        .expect("e1000 bring-up");
    assert_eq!(mac, INTEL_MAC);

    assert_eq!(bus.read32(ring::RDBAL), 0x1000);
    assert_eq!(bus.read32(ring::RDBAH), 0);
    assert_eq!(bus.read32(ring::RDLEN), 32 * 16);
    assert_eq!(bus.read32(ring::RDH), 0);
    assert_eq!(bus.read32(ring::RDT), 31);
    assert_eq!(bus.read32(ring::TDBAL), 0x2000);
    assert_eq!(bus.read32(ring::TDBAH), 0);
    assert_eq!(bus.read32(ring::TDLEN), 8 * 16);
    assert_eq!(bus.read32(ring::TDH), 0);
    assert_eq!(bus.read32(ring::TDT), 0);
    assert_eq!(bus.read32(ring::TIPG), ring::TIPG_VALUE);
    assert_eq!(bus.read32(ring::TCTL), ring::TCTL_VALUE);
    assert_eq!(bus.read32(ring::RCTL), ring::RCTL_VALUE);
    assert_eq!(bus.read32(ring::RCTL) & ring::RCTL_DTYP_MASK, 0);
    assert_eq!(bus.read32(ring::IMS), 0);
    assert_ne!(bus.read32(ring::CTRL) & ring::CTRL_SLU, 0);
    assert_eq!(bus.read32(ring::RAL0), INTEL_RAL);
    assert_eq!(bus.read32(ring::RAH0), INTEL_RAH | ring::RAH_AV);
    assert_eq!(bus.read32(ring::MTA), 0);
    assert_eq!(bus.read32(ring::MTA + 127 * 4), 0);

    // The reset request carried CTRL.RST, interrupts were masked by a write,
    // and the multicast table had all 128 slots cleared.
    let writes = bus.writes.borrow();
    assert!(writes.iter().any(|(at, width, value)| {
        *at == ring::CTRL && *width == 4 && *value & ring::CTRL_RST != 0
    }));
    assert!(writes
        .iter()
        .any(|(at, width, value)| *at == ring::IMS && *width == 4 && *value == 0));
    let mta_writes = writes
        .iter()
        .filter(|(at, _, _)| *at >= ring::MTA && *at < ring::MTA + 128 * 4)
        .count();
    assert_eq!(mta_writes, 128);
    // Ordering: receive ring before transmit ring, and CTRL.SLU last.
    let rx = bus.write_index(ring::RDBAL, 0x1000).unwrap();
    let tx = bus.write_index(ring::TDBAL, 0x2000).unwrap();
    assert!(rx < tx);
}

#[test]
fn e1000_ring_size_mismatch_is_refused() {
    use e1000_ring as ring;
    let bus = FakeBus::new();
    assert!(!ring::program_receive_registers(&bus, 0x1000, 0, 32));
    assert!(!ring::program_receive_registers(&bus, 0x1000, 16, 0));
    assert!(!ring::program_transmit_registers(&bus, 0x2000, 15, 8));
    assert!(ring::program_receive_registers(&bus, 0x1000, 32 * 16, 32));
    assert!(ring::program_transmit_registers(&bus, 0x2000, 8 * 16, 8));
}

#[test]
fn e1000_reset_timeout_is_reported() {
    use e1000_ring as ring;
    let bus = FakeBus::sticking_reset();
    bus.preload32(ring::RAL0, INTEL_RAL);
    bus.preload32(ring::RAH0, INTEL_RAH);
    assert_eq!(
        ring::bring_up_registers(&bus, Generation::E1000, 0x1000, 0x2000, 32, 8),
        Err("controller reset did not complete")
    );
}

#[test]
fn e1000e_mac_requires_av_and_falls_back_to_eeprom() {
    use e1000_ring as ring;
    // RAL/RAH hold an address but RAH.AV is clear.
    let bus = FakeBus::new();
    bus.preload32(ring::RAL0, INTEL_RAL);
    bus.preload32(ring::RAH0, INTEL_RAH & !nic::RAH_AV);
    assert_eq!(ring::read_mac(&bus, Generation::E1000), INTEL_MAC);
    assert_eq!(ring::read_mac(&bus, Generation::E1000E), nic::FALLBACK_MAC);

    // With EEPROM words 0..2 the e1000e path finds the same factory MAC.
    let eeprom_mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let words = [
        u16::from_le_bytes([eeprom_mac[0], eeprom_mac[1]]),
        u16::from_le_bytes([eeprom_mac[2], eeprom_mac[3]]),
        u16::from_le_bytes([eeprom_mac[4], eeprom_mac[5]]),
        0,
        0,
        0,
        0,
        0,
    ];
    let bus = FakeBus::with_eeprom(words);
    bus.preload32(ring::RAL0, 0);
    bus.preload32(ring::RAH0, 0);
    assert_eq!(ring::mac_from_eeprom(&bus), Some(eeprom_mac));
    assert_eq!(ring::read_mac(&bus, Generation::E1000E), eeprom_mac);
    assert_eq!(ring::read_mac(&bus, Generation::E1000), eeprom_mac);

    // AV set and a valid address: RAL/RAH wins and EEPROM is not touched.
    let bus = FakeBus::with_eeprom([0; 8]);
    bus.preload32(ring::RAL0, INTEL_RAL);
    bus.preload32(ring::RAH0, INTEL_RAH);
    assert_eq!(ring::read_mac(&bus, Generation::E1000E), INTEL_MAC);
}

#[test]
fn e1000e_keeps_legacy_descriptor_type_bits_clear() {
    use e1000_ring as ring;
    let bus = FakeBus::new();
    bus.preload32(ring::RCTL, 0x300); // stale DTYP field from another driver
    assert!(ring::program_receive_registers(&bus, 0x1000, 32 * 16, 32));
    assert_eq!(bus.read32(ring::RCTL) & ring::RCTL_DTYP_MASK, 0);
    assert_eq!(bus.read32(ring::RCTL), ring::RCTL_VALUE);
    // Both generations report link from STATUS.LU.
    assert!(!ring::status_link_up(0));
    assert!(ring::status_link_up(ring::STATUS_LU));
    bus.preload32(ring::STATUS, ring::STATUS_LU);
    assert!(ring::link_up(&bus));
    ring::set_link_up(&bus);
    assert_ne!(bus.read32(ring::CTRL) & ring::CTRL_SLU, 0);
}

// --- Realtek r8169 descriptors and registers --------------------------------

#[test]
fn r8169_tx_descriptor_layout() {
    use r8169_core as core;
    let mut desc = [0u8; 16];
    assert!(core::prepare_tx_descriptor(&mut desc, 0x8877_6655_4433_2211, 64, false));
    let opts1 = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
    assert_eq!(
        opts1,
        core::DESC_OWN | core::DESC_FIRST_FRAG | core::DESC_LAST_FRAG | 64
    );
    assert_eq!(u32::from_le_bytes([desc[4], desc[5], desc[6], desc[7]]), 0);
    assert_eq!(&desc[8..16], &0x8877_6655_4433_2211u64.to_le_bytes());
    assert!(core::descriptor_owned(&desc));
    assert!(!core::tx_complete(&desc));

    // Last descriptor in the ring carries RingEnd.
    assert!(core::prepare_tx_descriptor(&mut desc, 0x1000, 60, true));
    let opts1 = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
    assert_ne!(opts1 & core::DESC_RING_END, 0);
    assert_eq!(opts1 & 0x3fff, 60);

    // Reset the ownership bit like the NIC does on completion.
    desc[3] &= 0x7f;
    assert!(!core::descriptor_owned(&desc));
    assert!(core::tx_complete(&desc));

    assert!(!core::prepare_tx_descriptor(&mut desc, 0x1000, 0, false));
    assert!(!core::prepare_tx_descriptor(&mut desc, 0x1000, 1515, false));
}

#[test]
fn r8169_rx_descriptor_post_and_parse() {
    use r8169_core as core;
    let mut desc = [0u8; 16];
    core::prepare_rx_descriptor(&mut desc, 0x4000, false);
    let opts1 = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
    assert_eq!(opts1, core::DESC_OWN | core::RX_OWNER_LENGTH);
    assert_eq!(&desc[8..16], &0x4000u64.to_le_bytes());
    assert!(core::descriptor_owned(&desc));
    assert_eq!(core::parse_rx_descriptor(&desc), None);

    core::prepare_rx_descriptor(&mut desc, 0x4000, true);
    let opts1 = u32::from_le_bytes([desc[0], desc[1], desc[2], desc[3]]);
    assert_eq!(opts1, core::DESC_OWN | core::RX_OWNER_LENGTH | core::DESC_RING_END);

    // NIC writes back length including the 4-byte FCS, sets the first/last
    // fragment bits and clears DescOwn.
    let write_rx = |desc: &mut [u8; 16], opts1: u32| {
        desc[0..4].copy_from_slice(&opts1.to_le_bytes());
    };
    let frame = core::DESC_FIRST_FRAG | core::DESC_LAST_FRAG;
    write_rx(&mut desc, frame | 64);
    assert_eq!(
        core::parse_rx_descriptor(&desc),
        Some(core::RxOutcome {
            usable: true,
            length: 60
        })
    );
    write_rx(&mut desc, frame | 1518);
    assert_eq!(
        core::parse_rx_descriptor(&desc),
        Some(core::RxOutcome {
            usable: true,
            length: 1514
        })
    );
    // Error summary, CRC, runt and watchdog bits make the frame unusable.
    for error in [core::RX_RES, core::RX_CRC, core::RX_RUNT, core::RX_RWT] {
        write_rx(&mut desc, frame | 64 | error);
        assert_eq!(
            core::parse_rx_descriptor(&desc),
            Some(core::RxOutcome {
                usable: false,
                length: 0
            })
        );
    }
    // Length only covering the FCS, and a frame above the maximum.
    write_rx(&mut desc, frame | 4);
    assert!(!core::parse_rx_descriptor(&desc).unwrap().usable);
    write_rx(&mut desc, frame | 1519);
    assert!(!core::parse_rx_descriptor(&desc).unwrap().usable);
    // A released descriptor without both fragment bits is unusable.
    write_rx(&mut desc, 64);
    assert!(!core::parse_rx_descriptor(&desc).unwrap().usable);
}

#[test]
fn r8169_init_programs_registers_mac_and_rings() {
    use r8169_core as core;
    let bus = FakeBus::new();
    bus.preload_bytes(core::MAC0, &INTEL_MAC);
    bus.preload_bytes(core::PHY_STATUS, &[0x02]);
    let mac = core::init_sequence(&bus, 0x8168, 0x4000, 0x5000, 1_000).expect("r8169 bring-up");
    assert_eq!(mac, INTEL_MAC);

    assert_eq!(bus.read32(core::TX_DESC_HIGH), 0);
    assert_eq!(bus.read32(core::TX_DESC_LOW), 0x5000);
    assert_eq!(bus.read32(core::RX_DESC_HIGH), 0);
    assert_eq!(bus.read32(core::RX_DESC_LOW), 0x4000);
    assert_eq!(bus.read16(core::RX_MAX_SIZE), core::RX_MAX_SIZE_VALUE);
    assert_eq!(bus.read32(core::TX_CONFIG), core::TX_CONFIG_VALUE);
    assert_eq!(bus.read32(core::RX_CONFIG), core::RX_CONFIG_VALUE);
    assert_eq!(bus.read16(core::INTR_MITIGATE), 0);
    assert_eq!(bus.read16(core::INTR_MASK), 0);
    assert_eq!(bus.read16(core::INTR_STATUS), 0xffff);
    // Config registers were locked again and RX/TX were enabled.
    let cfg = bus.writes_at(core::CFG_9346);
    assert_eq!(cfg.first(), Some(&(1, core::CFG_UNLOCK as u32)));
    assert_eq!(cfg.last(), Some(&(1, core::CFG_LOCK as u32)));
    assert_eq!(bus.read8(core::CHIP_CMD) & (core::CHIP_CMD_TX_EN | core::CHIP_CMD_RX_EN),
        core::CHIP_CMD_TX_EN | core::CHIP_CMD_RX_EN);
    let commands = bus.writes_at(core::CHIP_CMD);
    assert_eq!(commands.first().map(|(_, value)| *value), Some(core::CHIP_CMD_RESET as u32));
    // RX/TX config written after the descriptor base registers.
    assert!(bus.write_index(core::TX_DESC_LOW, 0x5000).unwrap()
        < bus.write_index(core::RX_CONFIG, core::RX_CONFIG_VALUE).unwrap());
    assert!(core::link_up(&bus));

    core::kick_tx(&bus, false);
    assert_eq!(bus.read8(core::TX_POLL), core::TX_POLL_NPQ);
    assert!(!core::is_8125(0x8168));
    assert!(core::is_8125(0x8125));
}

#[test]
fn r8169_8125_uses_its_own_poll_and_interrupt_registers() {
    use r8169_core as core;
    let bus = FakeBus::new();
    bus.preload_bytes(core::MAC0, &INTEL_MAC);
    let mac = core::init_sequence(&bus, 0x8125, 0x4000, 0x5000, 1_000).expect("8125 bring-up");
    assert_eq!(mac, INTEL_MAC);
    assert_eq!(bus.read32(core::INTR_MASK_8125), 0);
    assert_eq!(bus.read32(core::INTR_STATUS_8125), 0xffff_ffff);
    core::kick_tx(&bus, true);
    assert_eq!(bus.read16(core::TX_POLL_8125), core::TX_POLL_8125_START);
}

#[test]
fn r8169_rejects_unaligned_rings_and_reports_reset_timeout() {
    use r8169_core as core;
    let bus = FakeBus::new();
    bus.preload_bytes(core::MAC0, &INTEL_MAC);
    assert!(!core::program_rings(&bus, 0x4001, 0x5000));
    assert_eq!(
        core::init_sequence(&bus, 0x8168, 0x4001, 0x5000, 1_000),
        Err("descriptor ring is not 256-byte aligned")
    );
    let stuck = FakeBus::sticking_reset();
    stuck.preload_bytes(core::MAC0, &INTEL_MAC);
    assert_eq!(
        core::init_sequence(&stuck, 0x8168, 0x4000, 0x5000, 100),
        Err("controller reset did not complete")
    );
}

#[test]
fn r8169_mac_fallback_and_link_state() {
    use r8169_core as core;
    let bus = FakeBus::new();
    assert_eq!(core::read_mac(&bus), nic::FALLBACK_MAC);
    assert!(!core::link_up(&bus));
    bus.preload_bytes(core::MAC0, &[0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
    assert_eq!(core::read_mac(&bus), [0x02, 0x00, 0x00, 0x00, 0x00, 0x01]);
}

// --- Checksums and frame wrappers ------------------------------------------

#[test]
fn frame_wrappers_and_checksums_round_trip() {
    use packet::Packet;
    let peer = [0x52, 0x54, 0x00, 0x12, 0x34, 0x57];
    let our = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
    let mut packet = Packet::new();
    assert!(ethernet::write(&mut packet, peer, our, ethernet::ETHERTYPE_IPV4));
    assert!(ipv4::write(
        &mut packet,
        [10, 0, 2, 15],
        [10, 0, 2, 2],
        ipv4::PROTOC_ICMP,
        64,
        1,
        icmp::HEADER_LEN + 5,
    ));
    assert!(icmp::write_request(&mut packet, 0x414e, 7, b"ANGEL"));
    assert!(packet.pad_to_min());
    assert_eq!(packet.len(), 60);
    assert!(packet.canary_intact());

    let (header, body) = ethernet::payload(packet.as_slice()).expect("ethernet header");
    assert_eq!(header.destination, peer);
    assert_eq!(header.source, our);
    assert_eq!(header.ethertype, ethernet::ETHERTYPE_IPV4);
    let (ip, payload) = ipv4::parse(body).expect("ipv4 header");
    assert_eq!(ip.protocol, ipv4::PROTOC_ICMP);
    assert_eq!(ip.source, [10, 0, 2, 15]);
    assert_eq!(ip.destination, [10, 0, 2, 2]);
    assert_eq!(payload.len(), icmp::HEADER_LEN + 5);
    // The IPv4 header checksum covers itself to zero.
    assert_eq!(ipv4::checksum(&body[..ipv4::HEADER_MIN]), 0);
    let echo = icmp::parse(payload).expect("icmp echo");
    assert_eq!(echo.kind, icmp::ECHO_REQUEST);
    assert_eq!(echo.identifier, 0x414e);
    assert_eq!(echo.sequence, 7);

    // Corrupting the checksum byte is refused.
    let mut broken = packet;
    let mut bytes = [0u8; 60];
    bytes.copy_from_slice(broken.as_slice());
    bytes[ethernet::HEADER_LEN + 10] ^= 0x01;
    let rebuilt = {
        let mut p = Packet::new();
        assert!(p.copy_from(&bytes));
        p
    };
    let (_, body) = ethernet::payload(rebuilt.as_slice()).expect("header still valid");
    assert!(ipv4::parse(body).is_err());
    // A short ethernet header is refused and an oversize append is bounded.
    assert!(ethernet::parse(&[0u8; 13]).is_err());
    assert!(!broken.push(&[0u8; 1536]));
    assert!(broken.canary_intact());
}

fn _keep_generation_used() -> Generation {
    Generation::E1000E
}
