//! ANGEL NET E1000 — Intel 82540EM (QEMU `e1000`) and e1000e driver.
//!
//! Polled, interrupt-free and single-owner. `init` maps BAR0 uncached, enables
//! memory space and bus mastering, resets the controller, programs the receive
//! and transmit descriptor rings and brings the link up. Every interrupt source
//! stays masked: the stack drains the receive ring from [`receive`], which the
//! shell and the boot self-test call. Nothing here runs from an interrupt.
//!
//! The register sequence, legacy descriptor layout and MAC resolution live in
//! [`super::e1000_ring`], shared by the legacy e1000 (82540/82544/82545) and
//! e1000e (82574L, 82567, 82579, I217/I218/I219) generations. The e1000e
//! generation requires `RAH.AV` for the RAL/RAH address, falls back to EEPROM
//! words 0..2, keeps `RCTL.DTYP` at zero for legacy descriptors and waits
//! longer for PHY auto-negotiation.
//!
//! Descriptor storage and packet buffers live in one fixed BSS arena. The kernel
//! identity-maps its image, so the address handed to the device is also the
//! address the CPU writes. A descriptor is owned by the hardware until its status
//! word is cleared, and by the CPU after that; `STATE` serialises every access.

use core::ptr;
use core::sync::atomic::{fence, Ordering};

use super::e1000_ring::{self as ring, Generation};
use super::ethernet::Mac;
use super::nic;
use super::packet::{Packet, MAX_FRAME};
use super::regs::{MmioBus, RegisterBus};
use crate::paging;
use crate::pci;
use crate::sync::SpinLock;

pub const VENDOR_INTEL: u16 = nic::VENDOR_INTEL;
/// Legacy 82540EM (QEMU `e1000`), 82544, 82545 plus the e1000e IDs the old
/// driver accepted. `net::nic::NIC_TABLE` is the full selection table now.
pub const SUPPORTED: [u16; 5] = [0x100E, 0x100F, 0x100C, 0x10D3, 0x153A];
pub const MMIO_BYTES: usize = ring::MMIO_BYTES;
pub const RX_COUNT: usize = ring::RX_COUNT;
pub const TX_COUNT: usize = ring::TX_COUNT;
pub const BUFFER_BYTES: usize = ring::BUFFER_BYTES;
/// Hard limit for one frame: 1514 bytes plus the local guard margin.
pub const FRAME_MAX: usize = ring::FRAME_MAX;
/// Used only when the controller reports an unusable factory address.
pub const FALLBACK_MAC: Mac = nic::FALLBACK_MAC;

#[repr(align(4096))]
struct RxRing([[u8; ring::DESC_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxRing([[u8; ring::DESC_BYTES]; TX_COUNT]);
#[repr(align(4096))]
struct RxPool([[u8; BUFFER_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxPool([[u8; BUFFER_BYTES]; TX_COUNT]);

static mut RX_RING: RxRing = RxRing([[0; ring::DESC_BYTES]; RX_COUNT]);
static mut TX_RING: TxRing = TxRing([[0; ring::DESC_BYTES]; TX_COUNT]);
static mut RX_POOL: RxPool = RxPool([[0; BUFFER_BYTES]; RX_COUNT]);
static mut TX_POOL: TxPool = TxPool([[0; BUFFER_BYTES]; TX_COUNT]);

fn rx_ring() -> &'static mut [[u8; ring::DESC_BYTES]; RX_COUNT] {
    // SAFETY: the ring is a fixed BSS object with a stable address; every access
    // happens while `STATE` is held, so there is exactly one owner.
    unsafe { &mut (*ptr::addr_of_mut!(RX_RING)).0 }
}

fn tx_ring() -> &'static mut [[u8; ring::DESC_BYTES]; TX_COUNT] {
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
    generation: Generation,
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
    tx_pending: [bool; TX_COUNT],
}

static STATE: SpinLock<State> = SpinLock::new(State {
    ready: false,
    bar: 0,
    mac: [0; 6],
    link: false,
    generation: Generation::E1000,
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
    tx_pending: [false; TX_COUNT],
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

/// SAFETY: the device writes status and length words by DMA; volatile reads
/// observe the live values instead of cached copies.
unsafe fn descriptor_u16(bytes: &[u8; ring::DESC_BYTES], offset: usize) -> u16 {
    unsafe { ptr::read_volatile(ptr::addr_of!(bytes[offset]).cast::<u16>()) }
}

unsafe fn descriptor_u8(bytes: &[u8; ring::DESC_BYTES], offset: usize) -> u8 {
    // SAFETY: offset is inside the 16-byte descriptor and the word is updated
    // by the device.
    unsafe { ptr::read_volatile(ptr::addr_of!(bytes[offset])) }
}

unsafe fn set_descriptor_u8(bytes: &mut [u8; ring::DESC_BYTES], offset: usize, value: u8) {
    // SAFETY: the CPU owns the descriptor here; the write is a normal store into
    // the 16-byte descriptor, followed by a fence before the doorbell.
    unsafe { ptr::write_volatile(ptr::addr_of_mut!(bytes[offset]), value) };
}

/// Find a supported Intel controller in the read-only PCI table (legacy IDs).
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

fn program_receive(bus: &dyn RegisterBus) {
    let ring = rx_ring();
    let pool = rx_pool();
    for (index, descriptor) in ring.iter_mut().enumerate() {
        ring::prepare_rx_descriptor(descriptor, pool[index].as_ptr() as u64);
    }
    let base = ring.as_ptr() as u64;
    let bytes = (RX_COUNT * ring::DESC_BYTES) as u32;
    let _ = e1000_ring_program_rx(bus, base, bytes);
    fence(Ordering::SeqCst);
}

fn e1000_ring_program_rx(bus: &dyn RegisterBus, base: u64, bytes: u32) -> bool {
    ring::program_receive_registers(bus, base, bytes, RX_COUNT)
}

fn program_transmit(bus: &dyn RegisterBus) {
    let ring = tx_ring();
    let pool = tx_pool();
    for (index, descriptor) in ring.iter_mut().enumerate() {
        let address = pool[index].as_ptr() as u64;
        descriptor[0..8].copy_from_slice(&address.to_le_bytes());
        descriptor[8..16].fill(0);
    }
    let base = ring.as_ptr() as u64;
    let bytes = (TX_COUNT * ring::DESC_BYTES) as u32;
    let _ = ring::program_transmit_registers(bus, base, bytes, TX_COUNT);
    fence(Ordering::SeqCst);
}

fn link_up(bus: &dyn RegisterBus, timeout_ms: u64) -> bool {
    let deadline = super::now_ms().saturating_add(timeout_ms);
    loop {
        if ring::link_up(bus) {
            return true;
        }
        if super::now_ms() >= deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Bring one legacy e1000 controller up.
pub fn init(device: &pci::Device) -> Report {
    init_kind(device, Generation::E1000)
}

/// Bring one e1000e controller (82574L, ICH/PCH/I217/I218/I219) up.
pub fn init_e1000e(device: &pci::Device) -> Report {
    init_kind(device, Generation::E1000E)
}

fn init_kind(device: &pci::Device, generation: Generation) -> Report {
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
    // Also supports the legacy 0xCF8/0xCFC PCI configuration path. Disable
    // INTx while this driver owns the function in polling mode.
    if pci::enable_polled_mmio(device).is_none() {
        report.error = "PCI memory space or bus mastering could not be enabled";
        return report;
    }
    let bus = MmioBus::new(bar);
    // Reset with a bounded wait; e1000e controllers take a little longer to
    // release `CTRL.RST` after firmware hand-off.
    ring::begin_reset(&bus);
    let reset_deadline = super::now_ms().saturating_add(200);
    let mut reset_ok = false;
    loop {
        if ring::reset_done(&bus) {
            reset_ok = true;
            break;
        }
        if super::now_ms() >= reset_deadline {
            break;
        }
        core::hint::spin_loop();
    }
    if !reset_ok {
        report.error = "controller reset did not complete";
        return report;
    }
    ring::mask_interrupts(&bus);
    let mac = ring::read_mac(&bus, generation);
    ring::program_filter(&bus, &mac);
    program_receive(&bus);
    program_transmit(&bus);
    ring::set_link_up(&bus);
    // e1000e needs more time for PHY auto-negotiation on real copper; QEMU
    // reports link up at once, so its boot cost is unchanged.
    let link_budget = match generation {
        Generation::E1000 => 500,
        Generation::E1000E => 1500,
    };
    let link = link_up(&bus, link_budget);

    {
        let mut state = STATE.lock();
        state.ready = true;
        state.bar = bar;
        state.mac = mac;
        state.link = link;
        state.generation = generation;
        state.rx_next = 0;
        state.tx_next = 0;
        state.rx_frames = 0;
        state.rx_bytes = 0;
        state.rx_dropped = 0;
        state.rx_errors = 0;
        state.tx_frames = 0;
        state.tx_bytes = 0;
        state.tx_errors = 0;
        state.tx_timeouts = 0;
        state.tx_pending = [false; TX_COUNT];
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

/// Generation of the controller that is currently ready.
pub fn generation() -> Generation {
    STATE.lock().generation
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
    if state.tx_pending[index] {
        let status = unsafe { descriptor_u8(&tx_ring()[index], 12) };
        if !ring::tx_complete(status) {
            state.tx_errors += 1;
            return false;
        }
        state.tx_pending[index] = false;
    }
    {
        let buffer = &mut tx_pool()[index];
        buffer[..frame.len()].copy_from_slice(frame);
        let ring = tx_ring();
        let descriptor = &mut ring[index];
        let address = buffer.as_ptr() as u64;
        // Use the shared descriptor builder for the layout, then publish the
        // status byte with a volatile clear so the device sees the hand-off.
        let mut built = [0u8; ring::DESC_BYTES];
        if !ring::prepare_tx_descriptor(&mut built, address, frame.len() as u16) {
            return false;
        }
        descriptor.copy_from_slice(&built);
        // SAFETY: the descriptor is owned by the CPU until the doorbell below;
        // the volatile clear makes the status transition observable by the device.
        unsafe { set_descriptor_u8(descriptor, 12, 0) };
    }
    fence(Ordering::SeqCst);
    // SAFETY: register inside the mapped window; the tail pointer publishes the
    // descriptor that was just filled.
    MmioBus::new(bar).write32(ring::TDT, next as u32);
    state.tx_next = next;
    state.tx_pending[index] = true;

    let deadline = super::now_ms().saturating_add(20);
    let mut spins = 0u32;
    loop {
        let status = {
            let ring = tx_ring();
            // SAFETY: the device updates this byte by DMA; the volatile read
            // observes the completion instead of a cached value.
            unsafe { descriptor_u8(&ring[index], 12) }
        };
        if ring::tx_complete(status) {
            state.tx_pending[index] = false;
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
        // The DD status is the ownership hand-off. Read length and errors
        // only after observing it, so the CPU cannot use a stale DMA result.
        let status = unsafe { descriptor_u8(descriptor, 12) };
        if status & ring::RX_STATUS_DD == 0 {
            return None;
        }
        fence(Ordering::Acquire);
        (status, unsafe { descriptor_u16(descriptor, 8) }, unsafe {
            descriptor_u8(descriptor, 13)
        })
    };
    let usable = ring::rx_usable(status, errors);
    // The device-supplied length is clamped to the buffer that was posted; it is
    // never trusted to index the arena.
    let amount = ring::rx_clamped_length(length, BUFFER_BYTES);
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
    MmioBus::new(state.bar).write32(ring::RDT, index as u32);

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
