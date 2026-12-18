//! ANGEL NET E1000 RING — shared Intel e1000 / e1000e register and ring logic.
//!
//! The 82540/82544/82545 (e1000) and 82574L / ICH / PCH / I217 / I218 / I219
//! (e1000e) families share the legacy 16-byte descriptor layout, the RAL/RAH
//! receive address registers and the RCTL/TCTL/RDBAL/TDBAL register block.
//! This module keeps that shared logic free of pointers and globals and behind
//! [`RegisterBus`], so the same code drives MMIO in the kernel and a fake
//! register file in the host tests.
//!
//! e1000e differences covered here:
//! - `RAH.AV` (bit 31) is required before the factory address is trusted; an
//!   address that is absent or invalid falls back to the EEPROM read register
//!   (`EERD`), then to the fixed fallback address.
//! - `RCTL.DTYP` stays zero (legacy descriptor type); the e1000e controller
//!   would otherwise use 32-byte extended or packet-split descriptors.
//! - Interrupts stay masked through `IMC` and `ICR` is acknowledged by a read.
//! - The link wait is longer than for the e1000 path because a real PHY needs
//!   more than the emulated one to finish auto-negotiation.

use super::nic;
use super::regs::RegisterBus;

pub const VENDOR_INTEL: u16 = 0x8086;
/// Legacy 82540/82544/82545 controllers (QEMU `e1000`).
pub const SUPPORTED_E1000: [u16; 3] = [0x100E, 0x100F, 0x100C];
pub const MMIO_BYTES: usize = 128 * 1024;
pub const RX_COUNT: usize = 32;
pub const TX_COUNT: usize = 8;
pub const BUFFER_BYTES: usize = 2048;
/// Hard limit for one frame: 1514 bytes plus the local guard margin.
pub const FRAME_MAX: usize = 1514;
pub const DESC_BYTES: usize = 16;

// Register offsets shared by e1000 and e1000e.
pub const CTRL: u32 = 0x0000;
pub const STATUS: u32 = 0x0008;
pub const EERD: u32 = 0x0014;
pub const CTRL_EXT: u32 = 0x0018;
pub const ICR: u32 = 0x00C0;
pub const IMS: u32 = 0x00D0;
pub const IMC: u32 = 0x00D8;
pub const RCTL: u32 = 0x0100;
pub const TCTL: u32 = 0x0400;
pub const TIPG: u32 = 0x0410;
pub const RDBAL: u32 = 0x2800;
pub const RDBAH: u32 = 0x2804;
pub const RDLEN: u32 = 0x2808;
pub const RDH: u32 = 0x2810;
pub const RDT: u32 = 0x2818;
pub const TDBAL: u32 = 0x3800;
pub const TDBAH: u32 = 0x3804;
pub const TDLEN: u32 = 0x3808;
pub const TDH: u32 = 0x3810;
pub const TDT: u32 = 0x3818;
pub const MTA: u32 = 0x5200;
pub const RAL0: u32 = 0x5400;
pub const RAH0: u32 = 0x5404;

pub const CTRL_SLU: u32 = 1 << 6;
pub const CTRL_RST: u32 = 1 << 26;
pub const STATUS_LU: u32 = 1 << 1;
pub const RAH_AV: u32 = 1 << 31;
pub const RCTL_EN: u32 = 1 << 1;
pub const RCTL_UPE: u32 = 1 << 3;
pub const RCTL_MPE: u32 = 1 << 4;
/// Descriptor type field. Zero selects the legacy 16-byte RX descriptor; the
/// value written by [`program_receive_registers`] always clears it.
pub const RCTL_DTYP_MASK: u32 = 0x3 << 8;
pub const RCTL_BAM: u32 = 1 << 15;
pub const RCTL_SECRC: u32 = 1 << 26;
pub const TCTL_EN: u32 = 1 << 1;
pub const TCTL_PSP: u32 = 1 << 3;
pub const TCTL_CT: u32 = 0x10 << 4;
pub const TCTL_COLD: u32 = 0x40 << 12;

/// Accept multicast frames so IPv6 NDP groups pass the hardware filter; the
/// stack filters multicast addresses in `net::handle_ipv6`.
pub const RCTL_VALUE: u32 = RCTL_EN | RCTL_BAM | RCTL_MPE | RCTL_SECRC;
pub const TCTL_VALUE: u32 = TCTL_EN | TCTL_PSP | TCTL_CT | TCTL_COLD;
pub const TIPG_VALUE: u32 = 10 | (8 << 10) | (6 << 20);

pub const RX_STATUS_DD: u8 = 0x01;
pub const RX_STATUS_EOP: u8 = 0x02;
pub const TX_CMD_EOP: u8 = 0x01;
pub const TX_CMD_IFCS: u8 = 0x02;
pub const TX_CMD_RS: u8 = 0x08;
pub const TX_STATUS_DD: u8 = 0x01;

// e1000e EEPROM read register (`EERD`) layout: start bit 0, done bit 1, word
// address in bits 2..9 and the 16-bit data word in bits 16..31 (see Linux
// e1000e nvm.c: E1000_NVM_RW_REG_START=1, DONE=2, ADDR_SHIFT=2, DATA=16).
pub const EERD_START: u32 = 0x0000_0001;
pub const EERD_DONE: u32 = 0x0000_0002;
pub const EERD_ADDR_SHIFT: u32 = 2;
pub const EERD_DATA_SHIFT: u32 = 16;

/// Which Intel generation is being brought up. The descriptor rings and most
/// registers are identical; the MAC source check and link budget differ.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Generation {
    E1000,
    E1000E,
}

impl Generation {
    pub const fn driver_name(self) -> &'static str {
        match self {
            Generation::E1000 => "e1000",
            Generation::E1000E => "e1000e",
        }
    }
}

/// Write the address of one posted receive buffer into a legacy RX descriptor.
pub fn prepare_rx_descriptor(descriptor: &mut [u8; DESC_BYTES], buffer: u64) {
    descriptor[0..8].copy_from_slice(&buffer.to_le_bytes());
    descriptor[8..12].fill(0);
    descriptor[12] = 0;
    descriptor[13] = 0;
}

/// Fill one legacy TX descriptor for a single-buffer frame. The hardware reads
/// the buffer once and reports completion by setting `TX_STATUS_DD`.
pub fn prepare_tx_descriptor(
    descriptor: &mut [u8; DESC_BYTES],
    buffer: u64,
    length: u16,
) -> bool {
    if length == 0 || length as usize > FRAME_MAX {
        return false;
    }
    descriptor[0..8].copy_from_slice(&buffer.to_le_bytes());
    descriptor[8..10].copy_from_slice(&length.to_le_bytes());
    descriptor[10] = 0;
    descriptor[11] = TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS;
    descriptor[12] = 0;
    descriptor[13] = 0;
    descriptor[14..16].copy_from_slice(&0u16.to_le_bytes());
    true
}

pub fn tx_complete(status: u8) -> bool {
    status & TX_STATUS_DD != 0
}

/// A receive descriptor is usable when the device wrote it back (`DD`), it is
/// the end of one frame (`EOP`) and the error summary byte is zero.
pub fn rx_usable(status: u8, errors: u8) -> bool {
    status & RX_STATUS_DD != 0 && status & RX_STATUS_EOP != 0 && errors == 0
}

/// The device-supplied length is clamped to the posted buffer before any copy.
pub fn rx_clamped_length(length: u16, buffer_bytes: usize) -> usize {
    (length as usize).min(buffer_bytes)
}

/// Ask the controller for a global reset.
pub fn begin_reset(bus: &dyn RegisterBus) {
    bus.write32(CTRL, bus.read32(CTRL) | CTRL_RST);
}

/// True once the controller has finished the reset (`CTRL.RST` self-cleared).
pub fn reset_done(bus: &dyn RegisterBus) -> bool {
    bus.read32(CTRL) & CTRL_RST == 0
}

/// Bounded reset for callers without a wall clock. Returns false when the
/// controller never cleared `CTRL.RST`.
pub fn reset_controller(bus: &dyn RegisterBus, spins: u32) -> bool {
    begin_reset(bus);
    let mut remaining = spins;
    while remaining > 0 {
        if reset_done(bus) {
            return true;
        }
        remaining -= 1;
        core::hint::spin_loop();
    }
    reset_done(bus)
}

/// Mask every interrupt source and acknowledge any pending cause. The stack is
/// polled; nothing here installs a handler or uses MSI/MSI-X.
pub fn mask_interrupts(bus: &dyn RegisterBus) {
    // IMS is a write-one-to-set register. Writing zero leaves firmware-enabled
    // sources active, so clear all sources through IMC before reading ICR.
    bus.write32(IMC, u32::MAX);
    // Keep a zero IMS write for controllers that mirror the mask register in
    // memory; IMC above is the operation that actually disables sources.
    bus.write32(IMS, 0);
    let _ = bus.read32(ICR);
}

pub fn status_link_up(status: u32) -> bool {
    status & STATUS_LU != 0
}

pub fn set_link_up(bus: &dyn RegisterBus) {
    bus.write32(CTRL, bus.read32(CTRL) | CTRL_SLU);
}

pub fn link_up(bus: &dyn RegisterBus) -> bool {
    status_link_up(bus.read32(STATUS))
}

/// Read one EEPROM word through `EERD`. Bounded; `None` if the controller never
/// reports done (a device without a usable EEPROM path).
pub fn eeprom_read_word(bus: &dyn RegisterBus, address: u8) -> Option<u16> {
    let command = EERD_START | ((address as u32) << EERD_ADDR_SHIFT);
    bus.write32(EERD, command);
    for _ in 0..100_000u32 {
        let value = bus.read32(EERD);
        if value & EERD_DONE != 0 {
            return Some((value >> EERD_DATA_SHIFT) as u16);
        }
        core::hint::spin_loop();
    }
    None
}

/// Factory MAC address from EEPROM words 0..2 (the first six bytes).
pub fn mac_from_eeprom(bus: &dyn RegisterBus) -> Option<[u8; 6]> {
    let word0 = eeprom_read_word(bus, 0)?;
    let word1 = eeprom_read_word(bus, 1)?;
    let word2 = eeprom_read_word(bus, 2)?;
    let bytes = [
        word0 as u8,
        (word0 >> 8) as u8,
        word1 as u8,
        (word1 >> 8) as u8,
        word2 as u8,
        (word2 >> 8) as u8,
    ];
    if nic::valid_mac(&bytes) {
        Some(bytes)
    } else {
        None
    }
}

/// Resolve the controller MAC address. The legacy e1000 path trusts RAL/RAH
/// whenever the address is a valid unicast address (matching the older
/// driver); e1000e also requires `RAH.AV`. Both try EEPROM words 0..2 before the
/// fixed fallback address.
pub fn read_mac(bus: &dyn RegisterBus, generation: Generation) -> [u8; 6] {
    let low = bus.read32(RAL0);
    let high = bus.read32(RAH0);
    let words = nic::mac_from_words(low, high);
    let usable = match generation {
        Generation::E1000 => nic::valid_mac(&words),
        Generation::E1000E => high & RAH_AV != 0 && nic::valid_mac(&words),
    };
    if usable {
        return words;
    }
    if let Some(mac) = mac_from_eeprom(bus) {
        return mac;
    }
    nic::FALLBACK_MAC
}

/// Program RAL0/RAH0 with the active address and clear the 128-entry multicast
/// table. Broadcast frames are accepted through `RCTL.BAM`.
pub fn program_filter(bus: &dyn RegisterBus, mac: &[u8; 6]) {
    let low = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    let high = RAH_AV | mac[4] as u32 | ((mac[5] as u32) << 8);
    bus.write32(RAL0, low);
    bus.write32(RAH0, high);
    for index in 0..128u32 {
        bus.write32(MTA + index * 4, 0);
    }
}

/// Install the receive ring registers. `base` is the physical address of the
/// descriptor array and `bytes` its length (`count * 16`). `RCTL.DTYP` stays
/// zero, which selects legacy descriptors on e1000e as well as e1000.
pub fn program_receive_registers(
    bus: &dyn RegisterBus,
    base: u64,
    bytes: u32,
    count: usize,
) -> bool {
    if count == 0 || bytes as usize != count.saturating_mul(DESC_BYTES) {
        return false;
    }
    bus.write32(RDBAL, base as u32);
    bus.write32(RDBAH, (base >> 32) as u32);
    bus.write32(RDLEN, bytes);
    bus.write32(RDH, 0);
    bus.write32(RDT, count as u32 - 1);
    bus.write32(RCTL, RCTL_VALUE & !RCTL_DTYP_MASK);
    true
}

/// Install the transmit ring registers and enable the transmitter.
pub fn program_transmit_registers(
    bus: &dyn RegisterBus,
    base: u64,
    bytes: u32,
    count: usize,
) -> bool {
    if count == 0 || bytes as usize != count.saturating_mul(DESC_BYTES) {
        return false;
    }
    bus.write32(TDBAL, base as u32);
    bus.write32(TDBAH, (base >> 32) as u32);
    bus.write32(TDLEN, bytes);
    bus.write32(TDH, 0);
    bus.write32(TDT, 0);
    bus.write32(TIPG, TIPG_VALUE);
    bus.write32(TCTL, TCTL_VALUE);
    true
}

/// A simple transition record for the host test: the register writes the
/// bring-up makes, in order, without needing a driver state machine.
pub fn bring_up_registers(
    bus: &dyn RegisterBus,
    generation: Generation,
    rx_base: u64,
    tx_base: u64,
    rx_count: usize,
    tx_count: usize,
) -> Result<[u8; 6], &'static str> {
    if !reset_controller(bus, 100_000) {
        return Err("controller reset did not complete");
    }
    mask_interrupts(bus);
    let mac = read_mac(bus, generation);
    program_filter(bus, &mac);
    if !program_receive_registers(
        bus,
        rx_base,
        (rx_count * DESC_BYTES) as u32,
        rx_count,
    ) || !program_transmit_registers(bus, tx_base, (tx_count * DESC_BYTES) as u32, tx_count)
    {
        return Err("descriptor ring size is invalid");
    }
    set_link_up(bus);
    Ok(mac)
}
