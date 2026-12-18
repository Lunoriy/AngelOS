//! ANGEL NET R8169 CORE — Realtek RTL8168/8111 register and descriptor logic.
//!
//! The `r8169` family (RTL8168/8111, 810x and 8125 IDs) uses the Realtek
//! 16-byte descriptor layout with the options word first and the buffer address
//! at offset 8 — the reverse of the Intel layout. Descriptor ownership is the
//! high bit of the first word (`DescOwn`): the driver sets it to hand a
//! descriptor to the NIC, and the NIC clears it when the transfer is done.
//!
//! This module is pure logic behind [`RegisterBus`], so the kernel MMIO path
//! and the host test with a fake register file run the same code. Only basic
//! polled transmit and receive are implemented: no interrupt handler, no
//! firmware upload, no PHY page workarounds and no checksum/TSO offload.
//! `CPLUS_CMD` left by firmware is kept; the driver does not reprogram PHY
//! registers.

use super::nic;
use super::regs::RegisterBus;

pub const VENDOR_REALTEK: u16 = 0x10EC;
pub const MMIO_BYTES: usize = 4096;
pub const RX_COUNT: usize = 32;
pub const TX_COUNT: usize = 8;
pub const BUFFER_BYTES: usize = 2048;
pub const FRAME_MAX: usize = 1514;
pub const DESC_BYTES: usize = 16;
const FCS_BYTES: usize = 4;

// Register offsets (RTL8168/8111; RTL8125 uses the noted aliases).
pub const MAC0: u32 = 0x00;
pub const MAC4: u32 = 0x04;
pub const MAR0: u32 = 0x08;
pub const TX_DESC_LOW: u32 = 0x20;
pub const TX_DESC_HIGH: u32 = 0x24;
pub const CHIP_CMD: u32 = 0x37;
pub const TX_POLL: u32 = 0x38;
pub const INTR_MASK: u32 = 0x3c;
pub const INTR_STATUS: u32 = 0x3e;
pub const TX_CONFIG: u32 = 0x40;
pub const RX_CONFIG: u32 = 0x44;
pub const CFG_9346: u32 = 0x50;
pub const PHY_STATUS: u32 = 0x6c;
pub const RX_MAX_SIZE: u32 = 0xda;
pub const CPLUS_CMD: u32 = 0xe0;
pub const INTR_MITIGATE: u32 = 0xe2;
pub const RX_DESC_LOW: u32 = 0xe4;
pub const RX_DESC_HIGH: u32 = 0xe8;
// RTL8125 places its interrupt registers and TxPoll elsewhere.
pub const TX_POLL_8125: u32 = 0x90;
pub const INTR_MASK_8125: u32 = 0x38;
pub const INTR_STATUS_8125: u32 = 0x3c;

pub const CFG_UNLOCK: u8 = 0xc0;
pub const CFG_LOCK: u8 = 0x00;
pub const CHIP_CMD_RESET: u8 = 0x10;
pub const CHIP_CMD_TX_EN: u8 = 0x04;
pub const CHIP_CMD_RX_EN: u8 = 0x08;
pub const TX_POLL_NPQ: u8 = 0x40;
pub const TX_POLL_8125_START: u16 = 0x0001;

/// TxConfig: 3-byte inter-frame gap (3 << 24) and unlimited DMA burst (7 << 8).
pub const TX_CONFIG_VALUE: u32 = (3 << 24) | (7 << 8);
/// RxConfig: accept my unicast, broadcast and multicast; 128-byte interrupt
/// setting + unlimited DMA burst for the 8168/8111 family.
pub const RX_ACCEPT_MY_PHYS: u32 = 0x02;
pub const RX_ACCEPT_BROADCAST: u32 = 0x08;
pub const RX_ACCEPT_MULTICAST: u32 = 0x04;
pub const RX_CONFIG_VALUE: u32 =
    (1 << 15) | (1 << 14) | (7 << 8) | RX_ACCEPT_MY_PHYS | RX_ACCEPT_BROADCAST | RX_ACCEPT_MULTICAST;
/// Modes that must not receive anything: all-zero RxConfig accept bits.
pub const RX_CONFIG_ACCEPT_MASK: u32 = 0x0f;
pub const RX_MAX_SIZE_VALUE: u16 = 1536;

/// Descriptor bits shared by RX and TX.
pub const DESC_OWN: u32 = 1 << 31;
pub const DESC_RING_END: u32 = 1 << 30;
pub const DESC_FIRST_FRAG: u32 = 1 << 29;
pub const DESC_LAST_FRAG: u32 = 1 << 28;
/// RX status error bits: watchdog timer, receive error summary, runt, CRC.
pub const RX_RWT: u32 = 1 << 22;
pub const RX_RES: u32 = 1 << 21;
pub const RX_RUNT: u32 = 1 << 20;
pub const RX_CRC: u32 = 1 << 19;
pub const RX_ERROR_MASK: u32 = RX_RWT | RX_RES | RX_RUNT | RX_CRC;
pub const RX_LENGTH_MASK: u32 = 0x3fff;
pub const RX_OWNER_LENGTH: u32 = (BUFFER_BYTES as u32) & RX_LENGTH_MASK;

/// True for the RTL8125/8126/8127 register layout, which moves TxPoll and the
/// interrupt registers.
pub fn is_8125(device: u16) -> bool {
    matches!(device, 0x8125 | 0x8126 | 0x8127 | 0x3000 | 0x5000)
}

pub fn link_up(bus: &dyn RegisterBus) -> bool {
    bus.read8(PHY_STATUS) & 0x02 != 0
}

pub fn begin_reset(bus: &dyn RegisterBus) {
    bus.write8(CHIP_CMD, CHIP_CMD_RESET);
}

pub fn reset_active(bus: &dyn RegisterBus) -> bool {
    bus.read8(CHIP_CMD) & CHIP_CMD_RESET != 0
}

pub fn reset_controller(bus: &dyn RegisterBus, spins: u32) -> bool {
    begin_reset(bus);
    let mut remaining = spins;
    while remaining > 0 {
        if !reset_active(bus) {
            return true;
        }
        remaining -= 1;
        core::hint::spin_loop();
    }
    !reset_active(bus)
}

/// Mask and acknowledge interrupts. The stack polls, so no handler is used.
pub fn mask_interrupts(bus: &dyn RegisterBus, chip_8125: bool) {
    if chip_8125 {
        bus.write32(INTR_MASK_8125, 0);
        bus.write32(INTR_STATUS_8125, 0xffff_ffff);
    } else {
        bus.write16(INTR_MASK, 0);
        bus.write16(INTR_STATUS, 0xffff);
    }
}

pub fn unlock_config(bus: &dyn RegisterBus) {
    bus.write8(CFG_9346, CFG_UNLOCK);
}

pub fn lock_config(bus: &dyn RegisterBus) {
    bus.write8(CFG_9346, CFG_LOCK);
}

/// Read the factory MAC from the six IDR/MAC byte registers (`MAC0..MAC5`),
/// falling back to the two dword registers. Returns `None` when neither path
/// yields a valid unicast address.
pub fn read_mac_valid(bus: &dyn RegisterBus) -> Option<[u8; 6]> {
    let mut bytes = [0u8; 6];
    for (index, slot) in bytes.iter_mut().enumerate() {
        *slot = bus.read8(MAC0 + index as u32);
    }
    if let Some(mac) = nic::mac_from_bytes(&bytes) {
        return Some(mac);
    }
    let low = bus.read32(MAC0);
    let high = bus.read32(MAC4);
    nic::mac_from_idr(low, high)
}

/// Read the factory MAC from the registers, or the shared fallback when the
/// controller exposes no usable address.
pub fn read_mac(bus: &dyn RegisterBus) -> [u8; 6] {
    read_mac_valid(bus).unwrap_or(nic::FALLBACK_MAC)
}

/// Fill one TX descriptor: `opts1` at 0..4, `opts2` at 4..8 and the buffer
/// address at 8..16. `last_in_ring` sets `RingEnd` so the NIC wraps cleanly.
pub fn prepare_tx_descriptor(
    descriptor: &mut [u8; DESC_BYTES],
    buffer: u64,
    length: usize,
    last_in_ring: bool,
) -> bool {
    if length == 0 || length > FRAME_MAX {
        return false;
    }
    let mut opts1 = DESC_OWN | DESC_FIRST_FRAG | DESC_LAST_FRAG | length as u32;
    if last_in_ring {
        opts1 |= DESC_RING_END;
    }
    descriptor[0..4].copy_from_slice(&opts1.to_le_bytes());
    descriptor[4..8].fill(0);
    descriptor[8..16].copy_from_slice(&buffer.to_le_bytes());
    true
}

/// Post one RX descriptor to the NIC: owned by hardware, length field set to
/// the posted buffer size, `RingEnd` on the last slot.
pub fn prepare_rx_descriptor(
    descriptor: &mut [u8; DESC_BYTES],
    buffer: u64,
    last_in_ring: bool,
) {
    let mut opts1 = DESC_OWN | RX_OWNER_LENGTH;
    if last_in_ring {
        opts1 |= DESC_RING_END;
    }
    descriptor[0..4].copy_from_slice(&opts1.to_le_bytes());
    descriptor[4..8].fill(0);
    descriptor[8..16].copy_from_slice(&buffer.to_le_bytes());
}

pub fn descriptor_owned(descriptor: &[u8; DESC_BYTES]) -> bool {
    let opts1 = u32::from_le_bytes([
        descriptor[0],
        descriptor[1],
        descriptor[2],
        descriptor[3],
    ]);
    opts1 & DESC_OWN != 0
}

/// True when the NIC has finished with a TX descriptor (`DescOwn` cleared).
pub fn tx_complete(descriptor: &[u8; DESC_BYTES]) -> bool {
    !descriptor_owned(descriptor)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RxOutcome {
    /// True when the frame can be copied out (no error bit, sane length).
    pub usable: bool,
    /// Frame length without the trailing FCS the controller appends.
    pub length: usize,
}

/// Read one RX descriptor that the NIC has released. Returns `None` while the
/// descriptor is still owned by the hardware. The status length includes the
/// 4-byte FCS; it is removed from the returned length.
pub fn parse_rx_descriptor(descriptor: &[u8; DESC_BYTES]) -> Option<RxOutcome> {
    let opts1 = u32::from_le_bytes([
        descriptor[0],
        descriptor[1],
        descriptor[2],
        descriptor[3],
    ]);
    parse_rx_status(opts1)
}

/// Decode the single descriptor status word observed by the DMA reader.
pub fn parse_rx_status(opts1: u32) -> Option<RxOutcome> {
    if opts1 & DESC_OWN != 0 {
        return None;
    }
    let raw = (opts1 & RX_LENGTH_MASK) as usize;
    let errors = opts1 & RX_ERROR_MASK;
    if errors != 0
        || opts1 & (DESC_FIRST_FRAG | DESC_LAST_FRAG) != (DESC_FIRST_FRAG | DESC_LAST_FRAG)
        || raw <= FCS_BYTES
        || raw - FCS_BYTES > FRAME_MAX
    {
        return Some(RxOutcome {
            usable: false,
            length: 0,
        });
    }
    Some(RxOutcome {
        usable: true,
        length: raw - FCS_BYTES,
    })
}

/// Program the descriptor ring bases and the receive/transmit configuration.
/// Rings must be aligned to the 256-byte requirement of the controller.
pub fn program_rings(
    bus: &dyn RegisterBus,
    rx_base: u64,
    tx_base: u64,
) -> bool {
    if rx_base % 256 != 0 || tx_base % 256 != 0 {
        return false;
    }
    // High halves first, as the chip expects.
    bus.write32(TX_DESC_HIGH, (tx_base >> 32) as u32);
    bus.write32(TX_DESC_LOW, tx_base as u32);
    bus.write32(RX_DESC_HIGH, (rx_base >> 32) as u32);
    bus.write32(RX_DESC_LOW, rx_base as u32);
    bus.write16(RX_MAX_SIZE, RX_MAX_SIZE_VALUE);
    bus.write32(TX_CONFIG, TX_CONFIG_VALUE);
    bus.write32(RX_CONFIG, RX_CONFIG_VALUE);
    bus.write16(INTR_MITIGATE, 0);
    true
}

pub fn start(bus: &dyn RegisterBus) {
    let command = bus.read8(CHIP_CMD);
    bus.write8(CHIP_CMD, command | CHIP_CMD_TX_EN | CHIP_CMD_RX_EN);
}

pub fn kick_tx(bus: &dyn RegisterBus, chip_8125: bool) {
    if chip_8125 {
        bus.write16(TX_POLL_8125, TX_POLL_8125_START);
    } else {
        bus.write8(TX_POLL, TX_POLL_NPQ);
    }
}

/// Full bring-up through the register bus. Returns the factory MAC or the
/// error text stored in the driver report.
pub fn init_sequence(
    bus: &dyn RegisterBus,
    device: u16,
    rx_base: u64,
    tx_base: u64,
    reset_spins: u32,
) -> Result<[u8; 6], &'static str> {
    let chip_8125 = is_8125(device);
    if !reset_controller(bus, reset_spins) {
        return Err("controller reset did not complete");
    }
    mask_interrupts(bus, chip_8125);
    unlock_config(bus);
    if !program_rings(bus, rx_base, tx_base) {
        lock_config(bus);
        return Err("descriptor ring is not 256-byte aligned");
    }
    let mac = match read_mac_valid(bus) {
        Some(mac) => mac,
        None => {
            // Realtek filters incoming unicast through the MAC registers. A
            // synthetic fallback address that was never installed there cannot
            // receive replies, so do not report this controller as ready.
            lock_config(bus);
            return Err("controller MAC address is unavailable");
        }
    };
    lock_config(bus);
    start(bus);
    Ok(mac)
}
