//! xHCI USB controller — discovery and bring-up.
//!
//! Scope, stated exactly: this file finds the xHCI function on the PCI bus, maps
//! its register file, resets the controller, programs the device context base
//! address array, the command ring and the event ring, starts the controller
//! and proves the command path with a No-Op command whose completion event must
//! arrive. It then reads the root-hub port registers and reports what is
//! connected.
//!
//! **Not implemented:** slot allocation, address device, control transfers,
//! descriptor parsing, the HID boot protocol and the interrupt transfer path.
//! A keyboard or mouse on USB therefore produces no events yet; the PS/2 path is
//! the working one. `docs/architecture/input.md` lists what the next slice has
//! to add.
//!
//! All waits are bounded. A controller that does not answer is reported, never
//! hung on, and never fatal for the boot.

use core::ptr;

use crate::{paging, pci};

const PCI_CLASS: u8 = 0x0C;
const PCI_SUBCLASS: u8 = 0x03;
const PCI_PROG_IF: u8 = 0x30;

const CAP_CAPLENGTH: u64 = 0x00;
const CAP_HCSPARAMS1: u64 = 0x04;
const CAP_HCCPARAMS1: u64 = 0x10;
const CAP_DBOFF: u64 = 0x14;
const CAP_RTSOFF: u64 = 0x18;

const OP_USBCMD: u64 = 0x00;
const OP_USBSTS: u64 = 0x04;
const OP_CRCR: u64 = 0x18;
const OP_DCBAAP: u64 = 0x30;
const OP_CONFIG: u64 = 0x38;
const OP_PORTSC: u64 = 0x400;

const RUNTIME_IR0: u64 = 0x20;
const IR_ERSTSZ: u64 = 0x08;
const IR_ERSTBA: u64 = 0x10;
const IR_ERDP: u64 = 0x18;

const USBCMD_RS: u32 = 1 << 0;
const USBCMD_HCRST: u32 = 1 << 1;
const USBSTS_HCH: u32 = 1 << 0;
const USBSTS_CNR: u32 = 1 << 11;

const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_PLS_SHIFT: u32 = 5;
const PORTSC_SPEED_SHIFT: u32 = 10;

const TRB_TYPE_COMMAND: u32 = 23;
const TRB_TYPE_COMPLETION: u32 = 33;
const TRB_CYCLE: u32 = 1 << 0;
const TRB_IOC: u32 = 1 << 9;
const COMPLETION_SUCCESS: u32 = 1;

/// Bounded wait for a controller register. ~50 ms at 2 GHz.
const SPIN_LIMIT: usize = 100_000;

/// Command ring: 256 TRBs, 64-byte aligned as the controller requires.
#[repr(C, align(64))]
struct CommandRing([u64; 512]);
static mut COMMAND_RING: CommandRing = CommandRing([0; 512]);

#[repr(C, align(64))]
struct EventRing([u64; 128]);
static mut EVENT_RING: EventRing = EventRing([0; 128]);

#[repr(C, align(64))]
struct EventRingTable([u64; 4]);
static mut EVENT_RING_TABLE: EventRingTable = EventRingTable([0; 4]);

#[repr(C, align(64))]
struct DeviceContextArray([u64; 256]);
static mut DEVICE_CONTEXT_ARRAY: DeviceContextArray = DeviceContextArray([0; 256]);

pub const EVENT_RING_TRBS: usize = 64;
const PORT_ROWS: usize = 8;

#[derive(Clone, Copy)]
pub struct Report {
    pub found: bool,
    pub initialized: bool,
    pub bar: u64,
    pub caplength: u8,
    pub version: u16,
    pub max_slots: u32,
    pub max_ports: u32,
    pub scratchpad: u32,
    pub noop_ok: bool,
    pub ports_connected: u32,
    pub error: &'static str,
}

impl Report {
    const EMPTY: Report = Report {
        found: false,
        initialized: false,
        bar: 0,
        caplength: 0,
        version: 0,
        max_slots: 0,
        max_ports: 0,
        scratchpad: 0,
        noop_ok: false,
        ports_connected: 0,
        error: "not initialised",
    };
}

#[derive(Clone, Copy)]
pub struct PortInfo {
    pub port: u32,
    pub speed: u32,
    pub state: u32,
}

static mut REPORT: Report = Report::EMPTY;
static mut PORTS: [PortInfo; PORT_ROWS] = [PortInfo { port: 0, speed: 0, state: 0 }; PORT_ROWS];

pub fn info() -> Report {
    // SAFETY: written once during boot; afterwards copied out for diagnostics.
    unsafe { REPORT }
}

pub fn ports() -> ([PortInfo; PORT_ROWS], usize) {
    // SAFETY: written once during boot, read-only afterwards.
    unsafe { (PORTS, REPORT.max_ports.min(PORT_ROWS as u32) as usize) }
}

fn read32(base: u64, offset: u64) -> u32 {
    // SAFETY: `base` is the mapped, uncached register file; the offset is one
    // of the documented xHCI registers.
    unsafe { ptr::read_volatile((base + offset) as *const u32) }
}

fn write32(base: u64, offset: u64, value: u32) {
    // SAFETY: see `read32`.
    unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
}

fn read64(base: u64, offset: u64) -> u64 {
    // SAFETY: see `read32`; 64-bit registers are 64-bit aligned in the map.
    unsafe { ptr::read_volatile((base + offset) as *const u64) }
}

fn write64(base: u64, offset: u64, value: u64) {
    // SAFETY: see `read32`.
    unsafe { ptr::write_volatile((base + offset) as *mut u64, value) }
}

fn find_controller() -> Option<pci::Device> {
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class == PCI_CLASS && device.subclass == PCI_SUBCLASS && device.prog_if == PCI_PROG_IF
        {
            return Some(device);
        }
    }
    None
}

fn wait_until(base: u64, offset: u64, mask: u32, set: bool) -> bool {
    for _ in 0..SPIN_LIMIT {
        let value = read32(base, offset);
        if (value & mask != 0) == set {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

// The kernel image is identity-mapped writable, so the address of a static
// buffer is the physical address the controller needs. The address macros never
// create a reference to a mutable static, which an interrupt could change.
fn command_ring_address() -> u64 {
    core::ptr::addr_of!(COMMAND_RING) as u64
}

fn command_ring_slots() -> *mut u64 {
    // SAFETY: the address of a static is always valid; this creates no
    // reference and the caller writes through the raw pointer.
    unsafe { core::ptr::addr_of_mut!(COMMAND_RING.0).cast::<u64>() }
}

fn event_ring_address() -> u64 {
    core::ptr::addr_of!(EVENT_RING) as u64
}

fn event_ring_slots() -> *const u64 {
    // SAFETY: see `command_ring_slots`; reads are volatile and hardware-owned.
    unsafe { core::ptr::addr_of!(EVENT_RING.0).cast::<u64>() }
}

fn device_context_address() -> u64 {
    core::ptr::addr_of!(DEVICE_CONTEXT_ARRAY) as u64
}

/// Full bring-up. Returns a report; a missing or unresponsive controller is
/// described, not fatal.
pub fn init() -> Report {
    let mut report = Report { error: "", ..Report::EMPTY };
    let Some(device) = find_controller() else {
        report.error = "no xHCI controller";
        unsafe { REPORT = report };
        return report;
    };
    report.found = true;
    let bar = device.bars[0];
    report.bar = bar;
    if bar == 0 || device.bar_io[0] {
        report.error = "BAR0 is missing or an I/O port";
        unsafe { REPORT = report };
        return report;
    }
    let page = bar & !0xFFF;
    // First page: enough for CAPLENGTH, HCSPARAMS1 and the offsets.
    if !paging::map_mmio(page, 4096) {
        report.error = "register page could not be mapped";
        unsafe { REPORT = report };
        return report;
    }
    report.caplength = read32(bar, CAP_CAPLENGTH) as u8;
    let version = (read32(bar, CAP_CAPLENGTH) >> 16) as u16;
    report.version = version;
    let hcs1 = read32(bar, CAP_HCSPARAMS1);
    report.max_slots = hcs1 & 0xFF;
    report.max_ports = (hcs1 >> 24) & 0xFF;
    let hcc1 = read32(bar, CAP_HCCPARAMS1);
    let dboff = read32(bar, CAP_DBOFF) & !0x3;
    let rtsoff = read32(bar, CAP_RTSOFF) & !0x1F;
    if report.caplength < 0x20 || report.max_slots == 0 || report.max_ports == 0 {
        report.error = "capability registers are not plausible";
        unsafe { REPORT = report };
        return report;
    }
    report.scratchpad = (hcs1 >> 21) & 0x1F;
    let need = (dboff as u64 + 0x100)
        .max(rtsoff as u64 + 0x40)
        .max((OP_PORTSC + 0x10 * report.max_ports as u64) + 0x10);
    let bytes = ((need + 0xFFF) & !0xFFF) as usize;
    if !paging::map_mmio(page, bytes.min(1 << 20)) {
        report.error = "register file could not be mapped";
        unsafe { REPORT = report };
        return report;
    }

    let op = bar + report.caplength as u64;
    let runtime = bar + rtsoff as u64;
    let ir0 = runtime + RUNTIME_IR0;
    let _ = hcc1;

    // Reset: the controller must be idle first, then HCRST self-clears.
    if !wait_until(op, OP_USBSTS, USBSTS_CNR, false) {
        report.error = "controller not ready before reset (CNR stuck)";
        unsafe { REPORT = report };
        return report;
    }
    write32(op, OP_USBCMD, USBCMD_HCRST);
    let mut reset_seen = false;
    for _ in 0..SPIN_LIMIT {
        if read32(op, OP_USBCMD) & USBCMD_HCRST == 0 {
            reset_seen = true;
            break;
        }
        core::hint::spin_loop();
    }
    if !reset_seen {
        report.error = "controller reset did not complete";
        unsafe { REPORT = report };
        return report;
    }
    if !wait_until(op, OP_USBSTS, USBSTS_CNR, false) {
        report.error = "controller busy after reset (CNR stuck)";
        unsafe { REPORT = report };
        return report;
    }

    // Stops and scratchpads are a documented limit: with a controller that
    // needs scratchpad buffers the slot enable would fail, so refuse early.
    if report.scratchpad != 0 {
        report.error = "controller needs scratchpad buffers (unsupported)";
        report.initialized = false;
        unsafe { REPORT = report };
        return report;
    }

    write32(op, OP_CONFIG, report.max_slots);

    write64(op, OP_DCBAAP, device_context_address());

    let erst = core::ptr::addr_of!(EVENT_RING_TABLE) as u64;
    let event_ring = event_ring_address();
    // SAFETY: the event ring table is a static buffer owned by this module; one
    // segment covering `EVENT_RING_TRBS` entries, no interrupt moderation.
    unsafe {
        // ERST entry: 64-bit ring base, 32-bit segment size in TRBs, reserved.
        let entry = core::ptr::addr_of_mut!(EVENT_RING_TABLE.0).cast::<u64>();
        ptr::write_volatile(entry, event_ring);
        ptr::write_volatile(entry.add(1), EVENT_RING_TRBS as u64);
        ptr::write_volatile(entry.add(2), 0);
    }
    write32(ir0, IR_ERSTSZ, 1);
    write64(ir0, IR_ERSTBA, erst);
    write64(ir0, IR_ERDP, event_ring | (1 << 3));

    // Interrupts stay off: the command path is polled, which keeps this slice
    // out of the IRQ router until there is a transfer path to wake.
    write32(op, OP_USBCMD, USBCMD_RS);
    if !wait_until(op, OP_USBSTS, USBSTS_HCH, false) {
        report.error = "controller did not start (HCH still set)";
        unsafe { REPORT = report };
        return report;
    }

    let doorbell = bar + dboff as u64;
    let ring = command_ring_address();
    // SAFETY: the command ring is a static buffer owned by this module; entry 0
    // is the first slot and the ring is empty, so the consumer cycle is 1.
    unsafe {
        let table = command_ring_slots();
        ptr::write_volatile(table, 0);
        ptr::write_volatile(
            table.add(1),
            ((TRB_TYPE_COMMAND << 10) | TRB_IOC | TRB_CYCLE) as u64,
        );
    }
    write64(op, OP_CRCR, ring | 1);
    write32(doorbell, 0, 0);

    // Poll the event ring for the completion event of the No-Op command.
    let mut consumer: usize = 0;
    let mut cycle: u32 = 1;
    let mut ok = false;
    for _ in 0..SPIN_LIMIT {
        // SAFETY: the event ring is a static buffer filled by the controller;
        // reads are volatile because the hardware writes it.
        let (parameter, words) = unsafe {
            let base = event_ring_slots();
            (
                ptr::read_volatile(base.add(consumer * 2)),
                ptr::read_volatile(base.add(consumer * 2 + 1)),
            )
        };
        // A TRB is a 64-bit parameter followed by a status word in the low half
        // of the second word and a control word in the high half. The type and
        // the completion code live in the status word.
        let status = words as u32;
        let _control = (words >> 32) as u32;
        if status & TRB_CYCLE == cycle {
            let kind = (status >> 10) & 0x3F;
            let completion = (status >> 24) & 0xFF;
            // Advance the dequeue pointer and acknowledge the event, for every
            // event type: a completion we ignore must not be re-read.
            consumer += 1;
            if consumer == EVENT_RING_TRBS {
                consumer = 0;
                cycle ^= 1;
            }
            write64(
                ir0,
                IR_ERDP,
                (event_ring + (consumer as u64) * 16) | (1 << 3),
            );
            if kind == TRB_TYPE_COMPLETION {
                ok = completion == COMPLETION_SUCCESS;
                // The TRB parameter of a command completion carries the command
                // TRB address; zero is impossible for a ring we programmed
                // above `physical(EVENT_RING)`.
                let _ = parameter;
                break;
            }
        }
        core::hint::spin_loop();
    }
    report.noop_ok = ok;
    report.initialized = ok;
    if !ok {
        report.error = "No-Op command produced no success event";
    }

    // Root-hub port state. Read-only: no reset, no slot, no transfer.
    let mut connected = 0u32;
    let mut rows = 0usize;
    for port in 1..=report.max_ports {
        let portsc = read32(op, OP_PORTSC + 0x10 * (port as u64 - 1));
        if portsc & PORTSC_CCS != 0 {
            connected += 1;
            if rows < PORT_ROWS {
                // SAFETY: boot-time fill of a static table.
                unsafe {
                    PORTS[rows] = PortInfo {
                        port,
                        speed: (portsc >> PORTSC_SPEED_SHIFT) & 0xF,
                        state: (portsc >> PORTSC_PLS_SHIFT) & 0xF,
                    };
                }
                rows += 1;
            }
        }
        let _ = PORTSC_PED;
    }
    report.ports_connected = connected;
    if connected != 0 && ok {
        report.error = "connected port(s) await enumeration (PLANNED)";
    }
    unsafe { REPORT = report };
    report
}
