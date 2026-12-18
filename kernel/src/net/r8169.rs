//! ANGEL NET R8169 — Realtek RTL8168/8111 (and r8169-family) driver.
//!
//! Polled, interrupt-free and single-owner, mirroring the e1000 driver. The
//! Realtek register and descriptor logic lives in [`super::r8169_core`]: IDR0-5
//! MAC read, ChipCmd reset, TxPoll doorbell, RxConfig/TxConfig setup and the
//! 16-byte descriptors with options first and buffer address last. This file
//! owns the fixed BSS descriptor/buffer arena, the MMIO map and the state lock.
//! RTL8168/8111 PCIe functions commonly expose legacy port I/O in BAR0 and
//! their register window in BAR2, so the MMIO BAR is selected explicitly.
//!
//! The driver was written from the r8169 register definitions in the Linux
//! kernel and tested on the host with a fake register bus. QEMU 7.2 has no
//! RTL8168 model, so it has not been booted in the emulator.

use core::ptr;
use core::sync::atomic::{fence, Ordering};

use super::ethernet::Mac;
use super::nic;
use super::packet::{Packet, MAX_FRAME};
use super::r8169_core as rtl;
use super::regs::{MmioBus, RegisterBus};
use crate::paging;
use crate::pci;
use crate::sync::SpinLock;

pub const VENDOR_REALTEK: u16 = nic::VENDOR_REALTEK;
pub const MMIO_BYTES: usize = rtl::MMIO_BYTES;
pub const RX_COUNT: usize = rtl::RX_COUNT;
pub const TX_COUNT: usize = rtl::TX_COUNT;
pub const BUFFER_BYTES: usize = rtl::BUFFER_BYTES;
pub const FRAME_MAX: usize = rtl::FRAME_MAX;
pub const FALLBACK_MAC: Mac = nic::FALLBACK_MAC;
/// Bounded reset loop; the fake device in host tests clears the bit at once.
const RESET_SPINS: u32 = 4_000_000;

fn memory_bar(device: &pci::Device) -> Option<u64> {
    // RTL8168/8111 usually places its register window in BAR2. Older r8169
    // variants may instead expose it in BAR1 or BAR0.
    [2, 1, 0]
        .into_iter()
        .find_map(|index| {
            (device.bars[index] != 0 && !device.bar_io[index]).then_some(device.bars[index])
        })
}

#[repr(align(4096))]
struct RxRing([[u8; rtl::DESC_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxRing([[u8; rtl::DESC_BYTES]; TX_COUNT]);
#[repr(align(4096))]
struct RxPool([[u8; BUFFER_BYTES]; RX_COUNT]);
#[repr(align(4096))]
struct TxPool([[u8; BUFFER_BYTES]; TX_COUNT]);

static mut RX_RING: RxRing = RxRing([[0; rtl::DESC_BYTES]; RX_COUNT]);
static mut TX_RING: TxRing = TxRing([[0; rtl::DESC_BYTES]; TX_COUNT]);
static mut RX_POOL: RxPool = RxPool([[0; BUFFER_BYTES]; RX_COUNT]);
static mut TX_POOL: TxPool = TxPool([[0; BUFFER_BYTES]; TX_COUNT]);

fn rx_ring() -> &'static mut [[u8; rtl::DESC_BYTES]; RX_COUNT] {
    // SAFETY: fixed BSS object; every access happens while `STATE` is held.
    unsafe { &mut (*ptr::addr_of_mut!(RX_RING)).0 }
}

fn tx_ring() -> &'static mut [[u8; rtl::DESC_BYTES]; TX_COUNT] {
    // SAFETY: as above.
    unsafe { &mut (*ptr::addr_of_mut!(TX_RING)).0 }
}

fn rx_pool() -> &'static mut [[u8; BUFFER_BYTES]; RX_COUNT] {
    // SAFETY: fixed BSS storage, one buffer per posted receive descriptor.
    unsafe { &mut (*ptr::addr_of_mut!(RX_POOL)).0 }
}

fn tx_pool() -> &'static mut [[u8; BUFFER_BYTES]; TX_COUNT] {
    // SAFETY: fixed BSS storage, one buffer per transmit descriptor.
    unsafe { &mut (*ptr::addr_of_mut!(TX_POOL)).0 }
}

struct State {
    ready: bool,
    bar: u64,
    device_id: u16,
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
    device_id: 0,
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

// SAFETY: the NIC updates descriptor words by DMA; volatile reads observe the
// live ownership bit instead of a cached value.
unsafe fn descriptor_u32(bytes: &[u8; rtl::DESC_BYTES], offset: usize) -> u32 {
    unsafe { ptr::read_volatile(ptr::addr_of!(bytes[offset]).cast::<u32>()) }
}

unsafe fn set_descriptor_u32(bytes: &mut [u8; rtl::DESC_BYTES], offset: usize, value: u32) {
    // SAFETY: the CPU owns the descriptor when it writes it; the fence before
    // the doorbell publishes the rest of the descriptor.
    unsafe { ptr::write_volatile(ptr::addr_of_mut!(bytes[offset]).cast::<u32>(), value) };
}

fn post_receive_descriptors() {
    let ring = rx_ring();
    let pool = rx_pool();
    let last = RX_COUNT - 1;
    for (index, descriptor) in ring.iter_mut().enumerate() {
        rtl::prepare_rx_descriptor(
            descriptor,
            pool[index].as_ptr() as u64,
            index == last,
        );
    }
}

fn link_up(bus: &dyn RegisterBus, timeout_ms: u64) -> bool {
    let deadline = super::now_ms().saturating_add(timeout_ms);
    loop {
        if rtl::link_up(bus) {
            return true;
        }
        if super::now_ms() >= deadline {
            return false;
        }
        core::hint::spin_loop();
    }
}

/// Bring one Realtek r8169-family controller up.
pub fn init(device: &pci::Device) -> Report {
    let mut report = Report {
        found: true,
        ready: false,
        bus: device.bus,
        device: device.device,
        function: device.function,
        vendor: device.vendor,
        device_id: device.device_id,
        bar: memory_bar(device).unwrap_or(0),
        mac: [0; 6],
        link: false,
        rx_ring: RX_COUNT,
        tx_ring: TX_COUNT,
        error: "",
    };
    if rtl::is_8125(device.device_id) {
        report.error = "RTL8125-family controller needs a separate driver";
        return report;
    }
    let Some(bar) = memory_bar(device) else {
        report.error = "no usable MMIO BAR";
        return report;
    };
    if !paging::map_mmio(bar, MMIO_BYTES) {
        report.error = "MMIO BAR could not be mapped uncached";
        return report;
    }
    if pci::enable_polled_mmio(device).is_none() {
        report.error = "PCI memory space or bus mastering could not be enabled";
        return report;
    }
    let bus = MmioBus::new(bar);
    post_receive_descriptors();
    let ring = tx_ring();
    let pool = tx_pool();
    for (index, descriptor) in ring.iter_mut().enumerate() {
        descriptor[0..8].fill(0);
        descriptor[8..16].copy_from_slice(&(pool[index].as_ptr() as u64).to_le_bytes());
    }
    fence(Ordering::SeqCst);
    let rx_base = rx_ring().as_ptr() as u64;
    let tx_base = tx_ring().as_ptr() as u64;
    let mac = match rtl::init_sequence(&bus, device.device_id, rx_base, tx_base, RESET_SPINS) {
        Ok(mac) => mac,
        Err(error) => {
            report.error = error;
            return report;
        }
    };
    fence(Ordering::SeqCst);
    let link = link_up(&bus, 500);
    {
        let mut state = STATE.lock();
        state.ready = true;
        state.bar = bar;
        state.device_id = device.device_id;
        state.mac = mac;
        state.link = link;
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

/// Send one frame synchronously: wait until the NIC clears `DescOwn` on the
/// descriptor, or until the bounded wait expires.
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
    // A previous timed-out send may still be in flight. Never overwrite its
    // buffer until the device has released this descriptor.
    if unsafe { descriptor_u32(&tx_ring()[index], 0) } & rtl::DESC_OWN != 0 {
        state.tx_errors += 1;
        return false;
    }
    {
        let buffer = &mut tx_pool()[index];
        buffer[..frame.len()].copy_from_slice(frame);
        let ring = tx_ring();
        let descriptor = &mut ring[index];
        let address = buffer.as_ptr() as u64;
        let mut built = [0u8; rtl::DESC_BYTES];
        if !rtl::prepare_tx_descriptor(
            &mut built,
            address,
            frame.len(),
            index == TX_COUNT - 1,
        ) {
            return false;
        }
        // Publish the address and opts2 before transferring ownership. The
        // NIC can prefetch a ring slot even before the TxPoll doorbell.
        descriptor[4..16].copy_from_slice(&built[4..16]);
        fence(Ordering::Release);
        let opts1 = u32::from_le_bytes([built[0], built[1], built[2], built[3]]);
        unsafe { set_descriptor_u32(descriptor, 0, opts1) };
    }
    fence(Ordering::SeqCst);
    let bus = MmioBus::new(bar);
    rtl::kick_tx(&bus, rtl::is_8125(state.device_id));
    state.tx_next = next;

    let deadline = super::now_ms().saturating_add(20);
    let mut spins = 0u32;
    loop {
        let opts1 = {
            let ring = tx_ring();
            // SAFETY: the NIC clears the ownership bit by DMA.
            unsafe { descriptor_u32(&ring[index], 0) }
        };
        if opts1 & rtl::DESC_OWN == 0 {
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
/// consumed but the frame had an error or a bad length; `None` means the ring
/// is empty.
pub fn receive(out: &mut Packet) -> Option<usize> {
    let mut state = STATE.lock();
    if !state.ready {
        return None;
    }
    let index = state.rx_next;
    let outcome = {
        let ring = rx_ring();
        let descriptor = &ring[index];
        // SAFETY: the NIC writes the descriptor by DMA; the volatile read sees
        // the cleared ownership bit.
        let opts1 = unsafe { descriptor_u32(descriptor, 0) };
        if opts1 & rtl::DESC_OWN == 0 {
            fence(Ordering::Acquire);
        }
        rtl::parse_rx_status(opts1)
    };
    let Some(outcome) = outcome else {
        return None;
    };
    let mut copied = false;
    if outcome.usable && outcome.length <= BUFFER_BYTES {
        let buffer = &rx_pool()[index];
        copied = out.copy_from(&buffer[..outcome.length]);
    }
    // Hand the descriptor back to the NIC with a fresh buffer. The buffer
    // address is written first and the ownership bit last, so the NIC never
    // sees a descriptor that claims to be owned but points at stale data.
    {
        let ring = rx_ring();
        let descriptor = &mut ring[index];
        let address = rx_pool()[index].as_ptr() as u64;
        descriptor[4..8].fill(0);
        descriptor[8..16].copy_from_slice(&address.to_le_bytes());
        fence(Ordering::SeqCst);
        let opts1 = rtl::DESC_OWN
            | if index == RX_COUNT - 1 {
                rtl::DESC_RING_END
            } else {
                0
            }
            | rtl::RX_OWNER_LENGTH;
        // SAFETY: CPU owns the descriptor until this write; the NIC sees the
        // ownership bit only after the address is visible.
        unsafe { set_descriptor_u32(descriptor, 0, opts1) };
        state.rx_next = (index + 1) % RX_COUNT;
    }
    fence(Ordering::SeqCst);
    state.rx_frames += 1;
    if !outcome.usable {
        state.rx_errors += 1;
        state.rx_dropped += 1;
        return Some(0);
    }
    if !copied || outcome.length > MAX_FRAME {
        state.rx_dropped += 1;
        return Some(0);
    }
    state.rx_bytes += outcome.length as u64;
    Some(outcome.length)
}
