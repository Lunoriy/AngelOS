//! ANGEL NET E1000 — Intel 82540EM (and QEMU's `e1000`) driver.
//!
//! Polled, interrupt-free and single-owner. `init` maps BAR0 uncached, enables
//! memory space and bus mastering, resets the controller, programs the receive
//! and transmit descriptor rings and brings the link up. Every interrupt source
//! stays masked: the stack drains the receive ring from [`receive`], which the
//! shell and the boot self-test call. Nothing here runs from an interrupt.
//!
//! Descriptor storage and packet buffers live in one fixed BSS arena. The kernel
//! identity-maps its image, so the address handed to the device is also the
//! address the CPU writes. A descriptor is owned by the hardware until its status
//! word is cleared, and by the CPU after that; `STATE` serialises every access.

use core::ptr;
use core::sync::atomic::{fence, Ordering};

use super::ethernet::Mac;
use super::packet::{Packet, MAX_FRAME};
use crate::paging;
use crate::pci;
use crate::sync::SpinLock;

pub const VENDOR_INTEL: u16 = 0x8086;
/// 82540EM (QEMU `e1000`), 82544, 82545, 82574 and the ICH9 LEM.
pub const SUPPORTED: [u16; 5] = [0x100E, 0x100F, 0x100C, 0x10D3, 0x153A];
pub const MMIO_BYTES: usize = 128 * 1024;
pub const RX_COUNT: usize = 32;
pub const TX_COUNT: usize = 8;
pub const BUFFER_BYTES: usize = 2048;
/// Hard limit for one frame: 1514 bytes plus the local guard margin.
pub const FRAME_MAX: usize = 1514;
/// Used only when the controller reports an unusable factory address.
pub const FALLBACK_MAC: Mac = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];

const CTRL: u32 = 0x0000;
const STATUS: u32 = 0x0008;
const ICR: u32 = 0x00C0;
const IMS: u32 = 0x00D0;
const RCTL: u32 = 0x0100;
const TCTL: u32 = 0x0400;
const TIPG: u32 = 0x0410;
const RDBAL: u32 = 0x2800;
const RDBAH: u32 = 0x2804;
const RDLEN: u32 = 0x2808;
const RDH: u32 = 0x2810;
const RDT: u32 = 0x2818;
const TDBAL: u32 = 0x3800;
const TDBAH: u32 = 0x3804;
const TDLEN: u32 = 0x3808;
const TDH: u32 = 0x3810;
const TDT: u32 = 0x3818;
const MTA: u32 = 0x5200;
const RAL0: u32 = 0x5400;
const RAH0: u32 = 0x5404;

const CTRL_SLU: u32 = 1 << 6;
const CTRL_RST: u32 = 1 << 26;
const STATUS_LU: u32 = 1 << 1;
const RCTL_EN: u32 = 1 << 1;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const TCTL_CT: u32 = 0x10 << 4;
const TCTL_COLD: u32 = 0x40 << 12;
const RAH_AV: u32 = 1 << 31;

const DESC_BYTES: usize = 16;
const RX_STATUS_DD: u8 = 0x01;
const RX_STATUS_EOP: u8 = 0x02;
const TX_CMD_EOP: u8 = 0x01;
const TX_CMD_IFCS: u8 = 0x02;
const TX_CMD_RS: u8 = 0x08;
const TX_STATUS_DD: u8 = 0x01;

#[repr(align(4096))]
struct RxRing([[u8; DESC_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxRing([[u8; DESC_BYTES]; TX_COUNT]);
#[repr(align(4096))]
struct RxPool([[u8; BUFFER_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxPool([[u8; BUFFER_BYTES]; TX_COUNT]);

static mut RX_RING: RxRing = RxRing([[0; DESC_BYTES]; RX_COUNT]);
static mut TX_RING: TxRing = TxRing([[0; DESC_BYTES]; TX_COUNT]);
static mut RX_POOL: RxPool = RxPool([[0; BUFFER_BYTES]; RX_COUNT]);
static mut TX_POOL: TxPool = TxPool([[0; BUFFER_BYTES]; TX_COUNT]);

fn rx_ring() -> &'static mut [[u8; DESC_BYTES]; RX_COUNT] {
    // SAFETY: the ring is a fixed BSS object with a stable address; every access
    // happens while `STATE` is held, so there is exactly one owner.
    unsafe { &mut (*ptr::addr_of_mut!(RX_RING)).0 }
}

fn tx_ring() -> &'static mut [[u8; DESC_BYTES]; TX_COUNT] {
    // SAFETY: as above; the transmit ring has the same single-owner rule.
    unsafe { &mut (*ptr::addr_of_mut!(TX_RING)).0 }
}

fn rx_pool() -> &'static mut [[u8; BUFFER_BYTES]; RX_COUNT] {
    // SAFETY: fixed BSS storage, owned by the ring index that `STATE` tracks.
    unsafe { &mut (*ptr::addr_of_mut!(RX_POOL)).0 }
}

fn tx_pool() -> &'static mut [[u8; BUFFER_BYTES]; TX_COUNT] {
    // SAFETY: fixed BSS storage, one buffer per transmit descriptor.
    unsafe { &mut (*ptr::addr_of_mut!(TX_POOL)).0 }
}

struct State {
    ready: bool,
    bar: u64,
    mac: Mac,
    link: bool,
    rx_next: usize,
    tx_next: usize,
    rx_frames: u64,
    rx_bytes: u64,
    rx_dropped: u64,
    rx_errors: u64,
    tx_frames: u64,
    tx_bytes: u64,
    tx_errors: u64,
    tx_timeouts: u64,
}

static STATE: SpinLock<State> = SpinLock::new(State {
    ready: false,
    bar: 0,
    mac: [0; 6],
    link: false,
    rx_next: 0,
    tx_next: 0,
    rx_frames: 0,
    rx_bytes: 0,
    rx_dropped: 0,
    rx_errors: 0,
    tx_frames: 0,
    tx_bytes: 0,
    tx_errors: 0,
    tx_timeouts: 0,
});

#[derive(Clone, Copy)]
pub struct Report {
    pub found: bool,
    pub ready: bool,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub vendor: u16,
    pub device_id: u16,
    pub bar: u64,
    pub mac: Mac,
    pub link: bool,
    pub rx_ring: usize,
    pub tx_ring: usize,
    pub error: &'static str,
}

#[derive(Clone, Copy)]
pub struct Stats {
    pub ready: bool,
    pub link: bool,
    pub mac: Mac,
    pub rx_frames: u64,
    pub rx_bytes: u64,
    pub rx_dropped: u64,
    pub rx_errors: u64,
    pub tx_frames: u64,
    pub tx_bytes: u64,
    pub tx_errors: u64,
    pub tx_timeouts: u64,
}

// SAFETY: BAR0 is mapped writable, uncached and identity-mapped by `init`; each
// offset below is a documented register inside the 128 KiB window. `STATE`
// serialises access, and volatile keeps the compiler from folding the reads.
unsafe fn read32(bar: u64, register: u32) -> u32 {
    unsafe { ptr::read_volatile((bar + register as u64) as *const u32) }
}

unsafe fn write32(bar: u64, register: u32, value: u32) {
    // SAFETY: see `read32`; the register window is mapped and owned by this
    // driver once `init` returns.
    unsafe { ptr::write_volatile((bar + register as u64) as *mut u32, value) }
}

fn descriptor_address(bytes: &[u8; DESC_BYTES]) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&bytes[0..8]);
    u64::from_le_bytes(raw)
}

fn set_descriptor_address(bytes: &mut [u8; DESC_BYTES], address: u64) {
    bytes[0..8].copy_from_slice(&address.to_le_bytes());
}

unsafe fn descriptor_u16(bytes: &[u8; DESC_BYTES], offset: usize) -> u16 {
    // SAFETY: the device writes these words by DMA; a volatile read observes the
    // status word the driver just checked instead of a cached copy.
    unsafe { ptr::read_volatile(ptr::addr_of!(bytes[offset]).cast::<u16>()) }
}

unsafe fn descriptor_u8(bytes: &[u8; DESC_BYTES], offset: usize) -> u8 {
    // SAFETY: as above; the offset is inside the 16-byte descriptor.
    unsafe { ptr::read_volatile(ptr::addr_of!(bytes[offset])) }
}

unsafe fn set_descriptor_u8(bytes: &mut [u8; DESC_BYTES], offset: usize, value: u8) {
    // SAFETY: the CPU owns the descriptor here; the write is a normal store into
    // the 16-byte descriptor, followed by a fence before the doorbell.
    unsafe { ptr::write_volatile(ptr::addr_of_mut!(bytes[offset]), value) };
}

fn valid_mac(mac: &Mac) -> bool {
    mac != &[0; 6] && mac != &[0xFF; 6] && mac[0] & 0x01 == 0
}

/// Find a supported controller in the read-only PCI table.
pub fn find() -> Option<pci::Device> {
    for index in 0..pci::MAX_DEVICES {
        let device = pci::device(index)?;
        if device.class == 0x02
            && device.subclass == 0x00
            && device.vendor == VENDOR_INTEL
            && SUPPORTED.contains(&device.device_id)
        {
            return Some(device);
        }
    }
    None
}

fn reset(bar: u64) -> bool {
    // SAFETY: registers are mapped and owned by this driver.
    unsafe { write32(bar, CTRL, read32(bar, CTRL) | CTRL_RST) };
    let deadline = super::now_ms().saturating_add(100);
    while super::now_ms() < deadline {
        // SAFETY: as above.
        if unsafe { read32(bar, CTRL) } & CTRL_RST == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn program_filter(bar: u64, mac: Mac) {
    let low = u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]);
    let high = RAH_AV | mac[4] as u32 | ((mac[5] as u32) << 8);
    // SAFETY: registers inside the mapped window; called once, before RX/TX
    // enable, with `STATE` held.
    unsafe {
        write32(bar, RAL0, low);
        write32(bar, RAH0, high);
        let mut index = 0u32;
        while index < 128 {
            write32(bar, MTA + index * 4, 0);
            index += 1;
        }
    }
}

fn program_receive(bar: u64) {
    let ring = rx_ring();
    let pool = rx_pool();
    for (index, descriptor) in ring.iter_mut().enumerate() {
        let address = pool[index].as_ptr() as u64;
        set_descriptor_address(descriptor, address);
        descriptor[8..12].fill(0);
        descriptor[12] = 0;
        descriptor[13] = 0;
    }
    let base = ring.as_ptr() as u64;
    let bytes = (RX_COUNT * DESC_BYTES) as u32;
    // SAFETY: registers inside the mapped window; the ring and buffers are BSS
    // storage whose physical address is their virtual address.
    unsafe {
        write32(bar, RDBAL, base as u32);
        write32(bar, RDBAH, (base >> 32) as u32);
        write32(bar, RDLEN, bytes);
        write32(bar, RDH, 0);
        write32(bar, RDT, RX_COUNT as u32 - 1);
        write32(bar, RCTL, RCTL_EN | RCTL_BAM | RCTL_SECRC);
    }
    fence(Ordering::SeqCst);
}

fn program_transmit(bar: u64) {
    let ring = tx_ring();
    let pool = tx_pool();
    for (index, descriptor) in ring.iter_mut().enumerate() {
        set_descriptor_address(descriptor, pool[index].as_ptr() as u64);
        descriptor[8..12].fill(0);
        descriptor[12] = 0;
        descriptor[13] = 0;
    }
    let base = ring.as_ptr() as u64;
    let bytes = (TX_COUNT * DESC_BYTES) as u32;
    // SAFETY: as in `program_receive`.
    unsafe {
        write32(bar, TDBAL, base as u32);
        write32(bar, TDBAH, (base >> 32) as u32);
        write32(bar, TDLEN, bytes);
        write32(bar, TDH, 0);
        write32(bar, TDT, 0);
        write32(bar, TIPG, 10 | (8 << 10) | (6 << 20));
        write32(bar, TCTL, TCTL_EN | TCTL_PSP | TCTL_CT | TCTL_COLD);
    }
    fence(Ordering::SeqCst);
}

fn link_up(bar: u64, timeout_ms: u64) -> bool {
    let deadline = super::now_ms().saturating_add(timeout_ms);
    loop {
        // SAFETY: register inside the mapped window.
        if unsafe { read32(bar, STATUS) } & STATUS_LU != 0 {
            return true;
        }
        if super::now_ms() >= deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Bring one controller up. Errors are returned in the report; nothing is fatal.
pub fn init(device: &pci::Device) -> Report {
    let mut report = Report {
        found: true,
        ready: false,
        bus: device.bus,
        device: device.device,
        function: device.function,
        vendor: device.vendor,
        device_id: device.device_id,
        bar: device.bars[0],
        mac: [0; 6],
        link: false,
        rx_ring: RX_COUNT,
        tx_ring: TX_COUNT,
        error: "",
    };
    if device.bars[0] == 0 || device.bar_io[0] {
        report.error = "BAR0 is not a memory BAR";
        return report;
    }
    if !paging::map_mmio(device.bars[0], MMIO_BYTES) {
        report.error = "BAR0 could not be mapped uncached";
        return report;
    }
    let bar = device.bars[0];
    let command = match pci::config_read_u16(device, 0x04) {
        Some(value) => value,
        None => {
            report.error = "PCI command register is not readable";
            return report;
        }
    };
    let wanted = command | 0x0002 | 0x0004; // memory space + bus master
    if !pci::config_write_u16(device, 0x04, wanted) {
        report.error = "PCI command register is not writable";
        return report;
    }
    if !reset(bar) {
        report.error = "controller reset did not complete";
        return report;
    }
    // A read of ICR acknowledges and clears any pending interrupt cause.
    // SAFETY: register inside the mapped window.
    unsafe {
        let _ = read32(bar, ICR);
        write32(bar, IMS, 0);
    }
    // SAFETY: registers inside the mapped window.
    let low = unsafe { read32(bar, RAL0) };
    let high = unsafe { read32(bar, RAH0) };
    let mut mac = [0u8; 6];
    mac[0] = low as u8;
    mac[1] = (low >> 8) as u8;
    mac[2] = (low >> 16) as u8;
    mac[3] = (low >> 24) as u8;
    mac[4] = high as u8;
    mac[5] = (high >> 8) as u8;
    if !valid_mac(&mac) {
        mac = FALLBACK_MAC;
    }
    program_filter(bar, mac);
    program_receive(bar);
    program_transmit(bar);
    // SAFETY: register inside the mapped window; SLU asks the PHY for link up.
    unsafe { write32(bar, CTRL, read32(bar, CTRL) | CTRL_SLU) };
    let link = link_up(bar, 500);

    {
        let mut state = STATE.lock();
        state.ready = true;
        state.bar = bar;
        state.mac = mac;
        state.link = link;
        state.rx_next = 0;
        state.tx_next = 0;
    }
    report.ready = true;
    report.mac = mac;
    report.link = link;
    report
}

pub fn stats() -> Stats {
    let state = STATE.lock();
    Stats {
        ready: state.ready,
        link: state.link,
        mac: state.mac,
        rx_frames: state.rx_frames,
        rx_bytes: state.rx_bytes,
        rx_dropped: state.rx_dropped,
        rx_errors: state.rx_errors,
        tx_frames: state.tx_frames,
        tx_bytes: state.tx_bytes,
        tx_errors: state.tx_errors,
        tx_timeouts: state.tx_timeouts,
    }
}

pub fn is_ready() -> bool {
    STATE.lock().ready
}

pub fn mac() -> Mac {
    STATE.lock().mac
}

/// Send one frame synchronously: the descriptor is reclaimed only after the
/// device reports completion, or after a bounded wait that is counted.
pub fn transmit(frame: &[u8]) -> bool {
    if frame.len() < 14 || frame.len() > FRAME_MAX {
        return false;
    }
    let mut state = STATE.lock();
    if !state.ready {
        return false;
    }
    let bar = state.bar;
    let index = state.tx_next;
    let next = (index + 1) % TX_COUNT;
    {
        let buffer = &mut tx_pool()[index];
        buffer[..frame.len()].copy_from_slice(frame);
        let ring = tx_ring();
        let descriptor = &mut ring[index];
        set_descriptor_address(descriptor, buffer.as_ptr() as u64);
        descriptor[8..10].copy_from_slice(&(frame.len() as u16).to_le_bytes());
        descriptor[10] = 0;
        descriptor[11] = TX_CMD_EOP | TX_CMD_IFCS | TX_CMD_RS;
        // SAFETY: the descriptor is owned by the CPU until the doorbell below;
        // the volatile clear makes the status transition observable by the device.
        unsafe { set_descriptor_u8(descriptor, 12, 0) };
        descriptor[13] = 0;
        descriptor[14..16].copy_from_slice(&0u16.to_le_bytes());
    }
    fence(Ordering::SeqCst);
    // SAFETY: register inside the mapped window; the tail pointer publishes the
    // descriptor that was just filled.
    unsafe { write32(bar, TDT, next as u32) };
    state.tx_next = next;

    let deadline = super::now_ms().saturating_add(20);
    let mut spins = 0u32;
    loop {
        let status = {
            let ring = tx_ring();
            // SAFETY: the device updates this byte by DMA; the volatile read
            // observes the completion instead of a cached value.
            unsafe { descriptor_u8(&ring[index], 12) }
        };
        if status & TX_STATUS_DD != 0 {
            state.tx_frames += 1;
            state.tx_bytes += frame.len() as u64;
            return true;
        }
        spins += 1;
        if spins > 2_000_000 || super::now_ms() >= deadline {
            state.tx_timeouts += 1;
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Pull one frame out of the receive ring. `Some(0)` means a descriptor was
/// consumed but the frame could not be used (error, oversize or not the end of
/// the frame); `None` means the ring is empty.
pub fn receive(out: &mut Packet) -> Option<usize> {
    let mut state = STATE.lock();
    if !state.ready {
        return None;
    }
    let index = state.rx_next;
    let (status, length, errors) = {
        let ring = rx_ring();
        let descriptor = &ring[index];
        // SAFETY: the device writes the status and length words by DMA; volatile
        // reads take the live values, and the descriptor stays owned by the
        // hardware until the status is cleared below.
        unsafe {
            (
                descriptor_u8(descriptor, 12),
                descriptor_u16(descriptor, 8),
                descriptor_u8(descriptor, 13),
            )
        }
    };
    if status & RX_STATUS_DD == 0 {
        return None;
    }
    let usable = status & RX_STATUS_EOP != 0 && errors == 0;
    // The device-supplied length is clamped to the buffer that was posted; it is
    // never trusted to index the arena.
    let amount = (length as usize).min(BUFFER_BYTES);
    let mut copied = false;
    if usable {
        let buffer = &rx_pool()[index];
        copied = out.copy_from(&buffer[..amount]);
    }
    {
        let ring = rx_ring();
        let descriptor = &mut ring[index];
        // SAFETY: the CPU takes ownership of the descriptor here; clearing the
        // status is the hand-back point, followed by a fence before RDT.
        unsafe {
            set_descriptor_u8(descriptor, 12, 0);
            set_descriptor_u8(descriptor, 13, 0);
        }
        descriptor[8..10].copy_from_slice(&0u16.to_le_bytes());
        state.rx_next = (index + 1) % RX_COUNT;
    }
    fence(Ordering::SeqCst);
    // SAFETY: register inside the mapped window; RDT returns the descriptor to
    // the hardware after the CPU is done with it.
    unsafe { write32(state.bar, RDT, index as u32) };

    state.rx_frames += 1;
    if !usable {
        state.rx_errors += 1;
        state.rx_dropped += 1;
        return Some(0);
    }
    if !copied || amount > MAX_FRAME {
        state.rx_dropped += 1;
        return Some(0);
    }
    state.rx_bytes += amount as u64;
    Some(amount)
}
