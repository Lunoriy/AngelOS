//! ANGEL USB — xHCI bring-up with a HID boot keyboard, a HID boot mouse and
//! USB mass-storage sticks.
//!
//! The PCI pass already listed the controllers; this module takes the first
//! xHCI function, maps its register window, resets it, gives it a command ring,
//! an event ring, a scratchpad array when it asks for one, and the doorbells.
//! It then walks the root ports, resets each one that has a device, addresses
//! the device, reads its descriptors and selects the interface the
//! configuration descriptor declares:
//!
//! * a HID boot keyboard (subclass 1, protocol 1) or a HID boot mouse
//!   (protocol 2) gets one interrupt IN endpoint armed after the scan;
//! * an interface with class 8, subclass 6, protocol 0x50 gets the bulk-only
//!   transport: two bulk rings, one CBW/CSW page and one data page, all owned by
//!   that device, and INQUIRY, READ CAPACITY(10) and READ(10) over it.
//!
//! Every device owns its own context page, endpoint-0 ring, interrupt ring,
//! report page, bulk rings and data pages, all indexed by the device index in
//! `usb_endpoints::Table`, and a transfer event is matched to its device by
//! slot id and endpoint id. A stick in any root port therefore works, not only
//! the first one, and the keyboard's ring cannot be moved by a storage command.
//!
//! Everything is polled: the controller runs with interrupts masked and the
//! shell thread drains the event ring. Every register wait has a deadline in
//! microseconds, so a controller that never answers costs one line in the boot
//! log and nothing else. A device that leaves its port is marked gone: a read
//! from that stick returns an error at once, and `usb` and `block info` show
//! it. There is no hub support, no isochronous endpoint and no re-scan for a
//! device plugged in after boot.

use core::ptr;

// The storage pieces live in their own files and are declared here so the
// driver owns them: the wire format, the block layer, the endpoint table, the
// block sink and the read-only mount.
#[path = "usb_msc.rs"]
pub mod usb_msc;
#[path = "usb_block.rs"]
mod usb_block;
#[path = "usb_endpoints.rs"]
mod usb_endpoints;
#[path = "usb_storage.rs"]
pub mod usb_storage;
#[path = "usb_mount.rs"]
pub mod usb_mount;

use crate::cpu;
use crate::paging;
use crate::pci;
use self::usb_block::Geometry;
use self::usb_endpoints::{Kind, Table, MAX_DEVICES, NO_DEVICE};
use self::usb_msc::{Exchange, Link};
use crate::xhci_core::{
    decode_mouse_report, Consumer, Deadline, Decoder, MouseEvent, MouseQueue, Ring, REPORT_BYTES,
};


// ------------------------------- registers --------------------------------

const CAPLENGTH: u64 = 0x00;
const HCIVERSION: u64 = 0x02;
const HCSPARAMS1: u64 = 0x04;
const HCSPARAMS2: u64 = 0x08;
const HCCPARAMS1: u64 = 0x10;
const DBOFF: u64 = 0x14;
const RTSOFF: u64 = 0x18;

const USBCMD: u64 = 0x00;
const USBSTS: u64 = 0x04;
const DNCTRL: u64 = 0x14;
const CRCR: u64 = 0x18;
const DCBAAP: u64 = 0x30;
const CONFIG: u64 = 0x38;
const PORT_BASE: u64 = 0x400;
const PORT_STRIDE: u64 = 0x10;

const IMAN: u64 = 0x00;
const ERSTSZ: u64 = 0x08;
const ERSTBA: u64 = 0x10;
const ERDP: u64 = 0x18;

const USBCMD_RS: u32 = 1 << 0;
const USBCMD_HCRST: u32 = 1 << 1;
const USBSTS_EINT: u32 = 1 << 3;
const USBSTS_HCH: u32 = 1 << 0;
const USBSTS_CNR: u32 = 1 << 11;
const USBSTS_HCE: u32 = 1 << 12;
const ERDP_EHB: u32 = 1 << 3;

const PORTSC_CCS: u32 = 1 << 0;
const PORTSC_PED: u32 = 1 << 1;
const PORTSC_OCA: u32 = 1 << 3;
const PORTSC_PR: u32 = 1 << 4;
const PORTSC_PLS_MASK: u32 = 0xF << 5;
const PORTSC_PP: u32 = 1 << 9;
const PORTSC_SPEED_SHIFT: u32 = 10;
const PORTSC_SPEED_MASK: u32 = 0xF << PORTSC_SPEED_SHIFT;
const PORTSC_PIC_MASK: u32 = 3 << 14;
const PORTSC_CSC: u32 = 1 << 17;
const PORTSC_PEC: u32 = 1 << 18;
const PORTSC_WRC: u32 = 1 << 19;
const PORTSC_OCC: u32 = 1 << 20;
const PORTSC_PRC: u32 = 1 << 21;
const PORTSC_PLC: u32 = 1 << 22;
const PORTSC_CEC: u32 = 1 << 23;
/// The read/write fields a PORTSC write has to carry back unchanged.
const PORTSC_PRESERVE: u32 = PORTSC_PP | PORTSC_PIC_MASK | (1 << 25) | (1 << 26) | (1 << 27);
/// Write-one-to-clear change bits.
const PORTSC_CHANGES: u32 =
    PORTSC_CSC | PORTSC_PEC | PORTSC_WRC | PORTSC_OCC | PORTSC_PRC | PORTSC_PLC | PORTSC_CEC;

// TRB types.
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_ADDRESS_DEVICE: u32 = 11;
const TRB_CONFIGURE_ENDPOINT: u32 = 12;
const TRB_RESET_DEVICE: u32 = 17;
const EVT_TRANSFER: u32 = 32;
const EVT_COMMAND: u32 = 33;
const EVT_PORT_STATUS: u32 = 34;

const TRB_CYCLE: u32 = 1 << 0;
const TRB_TC: u32 = 1 << 1;
const TRB_ISP: u32 = 1 << 2;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;
const TRB_TYPE_SHIFT: u32 = 10;

const CC_SUCCESS: u32 = 1;
const CC_SHORT_PACKET: u32 = 13;

const EP_TYPE_CONTROL: u32 = 4;
const EP_TYPE_INTERRUPT_IN: u32 = 7;
const EP_TYPE_BULK_OUT: u32 = 2;
const EP_TYPE_BULK_IN: u32 = 6;
const EP0_DCI: u8 = 1;

const CMD_TRBS: u16 = 32;
const EVT_TRBS: u16 = 256;
const EP0_TRBS: u16 = 32;
const EPIN_TRBS: u16 = 16;
const MSC_TRBS: u16 = 32;
const REPORT_BUFFERS: usize = 4;
const MAX_SCRATCHPAD: usize = 8;

const RESET_TIMEOUT_US: u64 = 100_000;
const RUN_TIMEOUT_US: u64 = 100_000;
const PORT_TIMEOUT_US: u64 = 150_000;
const CMD_TIMEOUT_US: u64 = 200_000;
const TRANSFER_TIMEOUT_US: u64 = 200_000;
/// One bulk stage of a mass-storage command. A stick that has not answered a
/// single stage in one second has stopped answering; the command fails and the
/// shell gets an error instead of a wait without end.
const MSC_TIMEOUT_US: u64 = 1_000_000;

// ------------------------------- memory ----------------------------------

#[repr(align(4096))]
struct Page([u8; 4096]);

static mut CMD_RING: Page = Page([0; 4096]);
static mut EVT_RING: Page = Page([0; 4096]);
static mut ERST: Page = Page([0; 4096]);
static mut DCBAA: Page = Page([0; 4096]);
static mut INPUT_CTX: Page = Page([0; 4096]);
static mut DEV_CTX: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
/// One endpoint-0 ring per device index. Control transfers on one device never
/// move the producer state of another.
static mut EP0_RING: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut EPIN_RING: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
/// Bulk rings, CBW/CSW page and data page of each mass-storage device.
static mut MSC_IN_RING: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut MSC_OUT_RING: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut MSC_PACKET: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut MSC_DATA: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut DATA: Page = Page([0; 4096]);
static mut REPORTS: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut SCRATCH_ARRAY: Page = Page([0; 4096]);
static mut SCRATCH: [Page; MAX_SCRATCHPAD] = [const { Page([0; 4096]) }; MAX_SCRATCHPAD];

fn page_address(page: *mut Page) -> u64 {
    page as u64
}

/// One of the per-device pages. `index` is clamped, so a bad caller cannot step
/// outside the array.
fn device_slot(pages: *mut [Page; MAX_DEVICES], index: usize) -> *mut Page {
    // SAFETY: the cast keeps the base address, and `index` is clamped to the
    // length of the array, so the result points inside it.
    unsafe { (pages as *mut Page).add(index.min(MAX_DEVICES - 1)) }
}

fn device_page(pages: *mut [Page; MAX_DEVICES], index: usize) -> u64 {
    page_address(device_slot(pages, index))
}

// -------------------------------- TRBs ------------------------------------

#[derive(Clone, Copy)]
struct Trb {
    param: u64,
    status: u32,
    control: u32,
}

impl Trb {
    const fn empty() -> Self {
        Trb {
            param: 0,
            status: 0,
            control: 0,
        }
    }
}

fn write_trb(base: u64, index: u16, trb: Trb) {
    let address = base + index as u64 * 16;
    // SAFETY: the ring pages are page aligned BSS and `index` is bounded by the
    // ring size the caller owns. The control dword goes last: it carries the
    // cycle bit, which publishes the TRB to the controller.
    unsafe {
        ptr::write_volatile(address as *mut u64, trb.param);
        ptr::write_volatile((address + 8) as *mut u32, trb.status);
        ptr::write_volatile((address + 12) as *mut u32, trb.control);
    }
}

fn read_trb(base: u64, index: u16) -> Trb {
    let address = base + index as u64 * 16;
    // SAFETY: same bound as `write_trb`, and the event ring is controller-owned
    // memory this driver mapped as normal kernel memory.
    unsafe {
        Trb {
            param: ptr::read_volatile(address as *const u64),
            status: ptr::read_volatile((address + 8) as *const u32),
            control: ptr::read_volatile((address + 12) as *const u32),
        }
    }
}

fn trb_type(trb: &Trb) -> u32 {
    (trb.control >> TRB_TYPE_SHIFT) & 0x3F
}

/// Slot id carried by a Transfer or Command Completion event.
fn trb_event_slot(trb: &Trb) -> u8 {
    (trb.control >> 24) as u8
}

/// Device Context Index carried by a Transfer event, in bits 20:16.
fn trb_event_endpoint(trb: &Trb) -> u8 {
    ((trb.control >> 16) & 0x1F) as u8
}

/// Push one TRB on a producer ring and write the Link TRB when it wraps.
/// The control dword goes last: it carries the cycle bit, which publishes the
/// TRB to the controller.
fn push_trb(base: u64, ring: &mut Ring, mut trb: Trb) {
    let (index, cycle) = ring.slot();
    trb.control = (trb.control & !TRB_CYCLE) | if cycle { TRB_CYCLE } else { 0 };
    write_trb(base, index, trb);
    if let Some((link_index, link_cycle)) = ring.advance() {
        let link = Trb {
            param: base,
            status: 0,
            control: TRB_TC
                | (TRB_LINK << TRB_TYPE_SHIFT)
                | if link_cycle { TRB_CYCLE } else { 0 },
        };
        write_trb(base, link_index, link);
    }
}

// ------------------------------ reporting ---------------------------------

#[derive(Clone, Copy)]
pub struct Info {
    pub found: bool,
    pub bus: u8,
    pub device: u8,
    pub function: u8,
    pub bar: u64,
    pub version: u16,
    pub max_slots: u8,
    pub max_intrs: u8,
    pub ports: u8,
    pub scratchpad: u32,
    pub reset: bool,
    pub running: bool,
    pub keyboard: bool,
    pub keyboard_port: u8,
    pub vendor: u16,
    pub product: u16,
    pub address: u8,
    pub speed: u8,
    pub endpoint: u8,
    pub endpoint_mps: u16,
    pub interval: u8,
    pub live: bool,
    pub mouse: bool,
    pub mouse_port: u8,
    pub mouse_vendor: u16,
    pub mouse_product: u16,
    pub mouse_address: u8,
    pub mouse_endpoint: u8,
    pub mouse_endpoint_mps: u16,
    pub mouse_interval: u8,
    pub mouse_live: bool,
    /// Reports the mouse sent that were shorter than the three bytes a boot
    /// report needs. A device that keeps doing this is not a boot mouse.
    pub mouse_bad: u32,
    pub state: &'static str,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        found: false,
        bus: 0,
        device: 0,
        function: 0,
        bar: 0,
        version: 0,
        max_slots: 0,
        max_intrs: 0,
        ports: 0,
        scratchpad: 0,
        reset: false,
        running: false,
        keyboard: false,
        keyboard_port: 0,
        vendor: 0,
        product: 0,
        address: 0,
        speed: 0,
        endpoint: 0,
        endpoint_mps: 0,
        interval: 0,
        live: false,
        mouse: false,
        mouse_port: 0,
        mouse_vendor: 0,
        mouse_product: 0,
        mouse_address: 0,
        mouse_endpoint: 0,
        mouse_endpoint_mps: 0,
        mouse_interval: 0,
        mouse_live: false,
        mouse_bad: 0,
        state: "not initialised",
        error: "not initialised",
    };
}

static mut INFO: Info = Info::EMPTY;

pub fn info() -> Info {
    // SAFETY: written once during boot, then copied out for diagnostics.
    unsafe { INFO }
}

fn set_state(state: &'static str) {
    // SAFETY: single-threaded boot path.
    unsafe {
        INFO.state = state;
    }
}

fn fail(error: &'static str) {
    // SAFETY: single-threaded boot path.
    unsafe {
        INFO.error = error;
    }
    kprintln!("[ xhci ] error      {}", error);
}

// ------------------------------ controller --------------------------------

/// One transfer event, reduced to what the callers act on.
#[derive(Clone, Copy)]
struct Transfer {
    /// Completion code from the event's status dword.
    code: u32,
    /// Bytes the device did not move. Success is zero.
    residual: u32,
}

struct Controller {
    base: u64,
    op: u64,
    rt: u64,
    db: u64,
    max_slots: u8,
    ports: u8,
    cmd: Ring,
    /// One endpoint-0 ring per device.
    ep0: [Ring; MAX_DEVICES],
    /// One interrupt IN ring per attached HID device.
    epin: [Ring; MAX_DEVICES],
    /// One bulk IN and one bulk OUT ring per attached storage device.
    msc_in: [Ring; MAX_DEVICES],
    msc_out: [Ring; MAX_DEVICES],
    /// Per-device transport state for the bulk-only transport.
    msc_ready: [bool; MAX_DEVICES],
    msc_tag: [u32; MAX_DEVICES],
    msc_lun: [u8; MAX_DEVICES],
    events: Consumer,
    decoder: Decoder,
    mouse: MouseQueue,
    /// Slot id, endpoint indices, port and kind of every device, by device
    /// index. The index picks the device's context page, rings and pages.
    devices: Table,
    armed: [bool; MAX_DEVICES],
    report_index: [u8; MAX_DEVICES],
    armed_report: [u8; MAX_DEVICES],
    /// Device index of the keyboard and of the mouse, `NO_DEVICE` when absent.
    keyboard: u8,
    mouse_device: u8,
    ready: bool,
    live: bool,
    mouse_live: bool,
    command_code: u32,
    command_slot: u8,
}

impl Controller {
    const fn empty() -> Self {
        Controller {
            base: 0,
            op: 0,
            rt: 0,
            db: 0,
            max_slots: 0,
            ports: 0,
            cmd: Ring::new(CMD_TRBS),
            ep0: [Ring::new(EP0_TRBS); MAX_DEVICES],
            epin: [Ring::new(EPIN_TRBS); MAX_DEVICES],
            msc_in: [Ring::new(MSC_TRBS); MAX_DEVICES],
            msc_out: [Ring::new(MSC_TRBS); MAX_DEVICES],
            msc_ready: [false; MAX_DEVICES],
            msc_tag: [0; MAX_DEVICES],
            msc_lun: [0; MAX_DEVICES],
            events: Consumer::new(EVT_TRBS),
            decoder: Decoder::new(),
            mouse: MouseQueue::new(),
            devices: Table::new(),
            armed: [false; MAX_DEVICES],
            report_index: [0; MAX_DEVICES],
            armed_report: [0; MAX_DEVICES],
            keyboard: NO_DEVICE,
            mouse_device: NO_DEVICE,
            ready: false,
            live: false,
            mouse_live: false,
            command_code: 0,
            command_slot: 0,
        }
    }

    fn read32(&self, base: u64, offset: u64) -> u32 {
        // SAFETY: `offset` stays inside the register window `init` mapped.
        unsafe { ptr::read_volatile((base + offset) as *const u32) }
    }

    fn write32(&self, base: u64, offset: u64, value: u32) {
        // SAFETY: as `read32`.
        unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
    }

    fn read64(&self, base: u64, offset: u64) -> u64 {
        let low = self.read32(base, offset) as u64;
        let high = self.read32(base, offset + 4) as u64;
        low | (high << 32)
    }

    fn write64(&self, base: u64, offset: u64, value: u64) {
        self.write32(base, offset, value as u32);
        self.write32(base, offset + 4, (value >> 32) as u32);
    }

    fn status(&self) -> u32 {
        self.read32(self.op, USBSTS)
    }

    fn usbcmd(&self) -> u32 {
        self.read32(self.op, USBCMD)
    }

    fn port_offset(&self, port: u8) -> u64 {
        PORT_BASE + (port as u64 - 1) * PORT_STRIDE
    }

    fn doorbell(&self, slot: u8, target: u8) {
        // Doorbell 0 is the host controller; every other index is a device
        // slot. The target is the endpoint's Device Context Index.
        self.write32(self.db, slot as u64 * 4, target as u32);
    }

    /// Wait until `mask` reads as `set` in the register at `offset`. `Some(elapsed
    /// microseconds)` on success; `None` when the deadline passed first.
    fn wait_bits(&self, base: u64, offset: u64, mask: u32, set: bool, micros: u64) -> Option<u64> {
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, micros);
        loop {
            if (self.read32(base, offset) & mask != 0) == set {
                return Some(elapsed_us(start));
            }
            if deadline.reached(tsc()) {
                return None;
            }
            core::hint::spin_loop();
        }
    }

    fn erase_events(&mut self) {
        // Start every event ring scan at the first TRB and clear EHB.
        self.events = Consumer::new(EVT_TRBS);
        self.update_erdp(0);
    }

    fn update_erdp(&self, index: u16) {
        let address = page_address(ptr::addr_of_mut!(EVT_RING)) + index as u64 * 16;
        // EHB clears the Event Handler Busy bit and acknowledges everything the
        // controller wrote below the new dequeue pointer.
        self.write64(self.rt, ERDP, address | ERDP_EHB as u64);
    }

    fn poll_event(&mut self) -> Option<Trb> {
        let (index, cycle) = self.events.slot();
        let trb = read_trb(page_address(ptr::addr_of_mut!(EVT_RING)), index);
        let trb_cycle = trb.control & TRB_CYCLE != 0;
        if trb_cycle != cycle {
            return None;
        }
        self.events.advance();
        let (next, _) = self.events.slot();
        self.update_erdp(next);
        Some(trb)
    }

    /// Push one TRB on the endpoint-0 ring of `device`. The ring and the slot
    /// both belong to that device, so a stick and the keyboard can never move
    /// each other's producer state.
    fn queue_ep0(&mut self, device: usize, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        push_trb(
            device_page(ptr::addr_of_mut!(EP0_RING), index),
            &mut self.ep0[index],
            trb,
        );
    }

    /// Push one TRB on the interrupt IN ring of `device`. The ring and report
    /// pages belong to that device, so two devices never share a dequeue state.
    fn queue_report(&mut self, device: usize, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        push_trb(
            device_page(ptr::addr_of_mut!(EPIN_RING), index),
            &mut self.epin[index],
            trb,
        );
    }

    /// Push one TRB on the bulk IN or bulk OUT ring of `device`. The two
    /// directions have separate rings and separate producers, so a command
    /// cannot overtake its own status stage.
    fn queue_bulk(&mut self, device: usize, dir_in: bool, trb: Trb) {
        let index = device.min(MAX_DEVICES - 1);
        if dir_in {
            push_trb(
                device_page(ptr::addr_of_mut!(MSC_IN_RING), index),
                &mut self.msc_in[index],
                trb,
            );
        } else {
            push_trb(
                device_page(ptr::addr_of_mut!(MSC_OUT_RING), index),
                &mut self.msc_out[index],
                trb,
            );
        }
    }

    fn command(&mut self, trb: Trb) -> Result<(u32, u8), &'static str> {
        push_trb(
            page_address(ptr::addr_of_mut!(CMD_RING)),
            &mut self.cmd,
            trb,
        );
        self.doorbell(0, 0);
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, CMD_TIMEOUT_US);
        loop {
            while let Some(event) = self.poll_event() {
                match trb_type(&event) {
                    EVT_COMMAND => {
                        let code = event.status >> 24;
                        let slot = (event.control >> 24) as u8;
                        return Ok((code, slot));
                    }
                    EVT_TRANSFER => {
                        // Reset and address device can retire an old transfer.
                        continue;
                    }
                    EVT_PORT_STATUS => continue,
                    _ => continue,
                }
            }
            if deadline.reached(tsc()) {
                return Err("no Command Completion event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// Wait for the transfer event of endpoint `dci` in `slot`. Port events
    /// that arrive in the meantime are handled at once, so a port that reports
    /// its device gone ends the wait with an error instead of letting it run
    /// into the deadline. The completion code is reported unchanged: a stall, a
    /// short packet and a bare failure all look different to the caller.
    fn wait_transfer(&mut self, slot: u8, dci: u8, micros: u64) -> Result<Transfer, &'static str> {
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, micros);
        loop {
            while let Some(event) = self.poll_event() {
                match trb_type(&event) {
                    EVT_TRANSFER => {
                        // A Transfer Event names its slot id in bits 31:24 and
                        // its endpoint id in bits 20:16 of the control dword.
                        if trb_event_endpoint(&event) != dci || trb_event_slot(&event) != slot {
                            continue;
                        }
                        return Ok(Transfer {
                            code: event.status >> 24,
                            residual: event.status & 0x00FF_FFFF,
                        });
                    }
                    EVT_COMMAND => {
                        self.command_code = event.status >> 24;
                        self.command_slot = (event.control >> 24) as u8;
                        continue;
                    }
                    EVT_PORT_STATUS => {
                        self.port_event(&event);
                        continue;
                    }
                    _ => continue,
                }
            }
            if slot == 0 || self.devices.find_slot(slot).is_none() {
                return Err("the device was removed");
            }
            if deadline.reached(tsc()) {
                return Err("no Transfer Event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// A port status change: acknowledge every change bit and, when the port
    /// reports no device any more, end the device that was attached to it. A
    /// removed stick is marked gone and its slot is dropped; a removed keyboard
    /// or mouse is disarmed so input falls back to PS/2 and serial.
    fn port_event(&mut self, event: &Trb) {
        let port = (event.param >> 24) as u8;
        let offset = self.port_offset(port.max(1));
        let status = self.read32(self.op, offset);
        self.write32(
            self.op,
            offset,
            (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
        );
        if status & PORTSC_CCS != 0 {
            return;
        }
        let removed = self.devices.detach_port(port);
        if removed.count == 0 {
            return;
        }
        let mut index = 0usize;
        while index < removed.count {
            let device = removed.devices[index] as usize;
            self.armed[device] = false;
            self.msc_ready[device] = false;
            if self.keyboard == device as u8 {
                self.keyboard = NO_DEVICE;
            }
            if self.mouse_device == device as u8 {
                self.mouse_device = NO_DEVICE;
            }
            // The storage record keeps what was learned about the stick, so
            // `usb` and `block info` can still show which stick was removed.
            // SAFETY: single-threaded polling path.
            unsafe {
                let record = &mut STORAGE[device.min(MAX_DEVICES - 1)];
                if record.present {
                    record.ready = false;
                    record.slot = 0;
                    record.state = "gone";
                    record.error = "the device was removed";
                }
            }
            index += 1;
        }
        fail("a USB device disconnected; its endpoints are no longer armed");
    }

    /// One control transfer on the endpoint-0 ring of `device`. `data` is a
    /// physical address in the driver's own BSS page; `length` is the number of
    /// bytes to move.
    fn control(
        &mut self,
        device: usize,
        setup: [u8; 8],
        data: u64,
        length: usize,
        dir_in: bool,
    ) -> Result<u32, &'static str> {
        let slot = self.devices.slot(device);
        if slot == 0 {
            return Err("no addressed device");
        }
        let word = u64::from_le_bytes([
            setup[0], setup[1], setup[2], setup[3], setup[4], setup[5], setup[6], setup[7],
        ]);
        let transfer_type = if length == 0 {
            0
        } else if dir_in {
            2
        } else {
            3
        };
        let setup_trb = Trb {
            param: word,
            status: 8,
            control: TRB_IDT
                | ((transfer_type as u32) << 17)
                | ((dir_in as u32) << 16)
                | (TRB_SETUP << TRB_TYPE_SHIFT),
        };
        self.queue_ep0(device, setup_trb);

        if length > 0 {
            let data_trb = Trb {
                param: data,
                status: length as u32,
                control: TRB_IOC | ((dir_in as u32) << 16) | (TRB_DATA << TRB_TYPE_SHIFT),
            };
            self.queue_ep0(device, data_trb);
        }

        // The status stage runs in the opposite direction of the data stage.
        let status_in = length == 0 || !dir_in;
        let status_trb = Trb {
            param: 0,
            status: 0,
            control: TRB_IOC | ((status_in as u32) << 16) | (TRB_STATUS << TRB_TYPE_SHIFT),
        };
        self.queue_ep0(device, status_trb);
        self.doorbell(slot, EP0_DCI);

        let transfer = self.wait_transfer(slot, EP0_DCI, TRANSFER_TIMEOUT_US)?;
        if transfer.code != CC_SUCCESS && transfer.code != CC_SHORT_PACKET {
            return Err("control transfer completed with an error");
        }
        Ok(length.saturating_sub(transfer.residual as usize) as u32)
    }

    fn get_descriptor(
        &mut self,
        device: usize,
        kind: u8,
        length: usize,
    ) -> Result<usize, &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x80; // device to host, standard, device
        setup[1] = 0x06; // GET_DESCRIPTOR
        setup[2] = 0x00; // descriptor index 0
        setup[3] = kind;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        let moved = self.control(
            device,
            setup,
            page_address(ptr::addr_of_mut!(DATA)),
            length,
            true,
        )?;
        Ok(moved as usize)
    }

    fn request(
        &mut self,
        device: usize,
        request: u8,
        value: u16,
        index: u16,
        length: usize,
    ) -> Result<(), &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x00; // host to device, standard, device
        setup[1] = request;
        setup[2] = (value & 0xFF) as u8;
        setup[3] = (value >> 8) as u8;
        setup[4] = (index & 0xFF) as u8;
        setup[5] = (index >> 8) as u8;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        self.control(device, setup, 0, length, false)?;
        Ok(())
    }

    fn class_request(
        &mut self,
        device: usize,
        request: u8,
        value: u16,
        index: u16,
    ) -> Result<(), &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x21; // host to device, class, interface
        setup[1] = request;
        setup[2] = (value & 0xFF) as u8;
        setup[3] = (value >> 8) as u8;
        setup[4] = (index & 0xFF) as u8;
        setup[5] = (index >> 8) as u8;
        self.control(device, setup, 0, 0, false)?;
        Ok(())
    }

    /// One control transfer on the stick's endpoint 0. The data stage uses that
    /// device's mass-storage data page, which is large enough for every reply
    /// this driver asks for.
    fn msc_control(
        &mut self,
        device: usize,
        setup: [u8; 8],
        length: usize,
        dir_in: bool,
    ) -> Result<u32, &'static str> {
        let data = device_page(ptr::addr_of_mut!(MSC_DATA), device);
        self.control(device, setup, data, length, dir_in)
    }

    /// One bulk transfer on the IN or OUT ring of `device`. A stall and a
    /// timeout come back as an outcome, not as a panic or a wait without end.
    fn msc_bulk(
        &mut self,
        device: usize,
        dir_in: bool,
        address: u64,
        length: usize,
        micros: u64,
    ) -> Link {
        let slot = self.devices.slot(device);
        let dci = match self.devices.get(device) {
            Some(entry) => {
                if dir_in {
                    entry.dci
                } else {
                    entry.dci_out
                }
            }
            None => 0,
        };
        if slot == 0 || dci == 0 || length == 0 {
            return Link::Failed;
        }
        self.queue_bulk(
            device,
            dir_in,
            Trb {
                param: address,
                status: length as u32,
                control: TRB_IOC
                    | ((dir_in as u32) << 16)
                    | (TRB_NORMAL << TRB_TYPE_SHIFT),
            },
        );
        self.doorbell(slot, dci);
        let Ok(transfer) = self.wait_transfer(slot, dci, micros) else {
            return if self.devices.attached(device) {
                Link::Timeout
            } else {
                Link::Failed
            };
        };
        let moved = length.saturating_sub(transfer.residual as usize) as u32;
        usb_msc::link_from_completion(Some(transfer.code), moved)
    }

    /// Recover from a halted bulk endpoint: clear both halts, then reset the
    /// bulk-only transport. Every request is bounded; a device that does not
    /// answer costs a log line and the failed command. A removed device is not
    /// reset: there is nothing left to talk to.
    fn msc_recover(&mut self, device: usize) {
        let Some(entry) = self.devices.get(device).copied() else {
            return;
        };
        if !entry.attached {
            return;
        }
        if entry.in_address != 0 {
            if let Err(error) =
                self.msc_control(device, usb_msc::clear_halt_setup(entry.in_address), 0, false)
            {
                kprintln!("[ xhci ] storage     clear halt failed: {}", error);
            }
        }
        if entry.out_address != 0 {
            if let Err(error) =
                self.msc_control(device, usb_msc::clear_halt_setup(entry.out_address), 0, false)
            {
                kprintln!("[ xhci ] storage     clear halt failed: {}", error);
            }
        }
        if let Err(error) = self.msc_control(
            device,
            usb_msc::bot_reset_setup(entry.interface as u16),
            0,
            false,
        ) {
            kprintln!("[ xhci ] storage     bulk-only reset failed: {}", error);
        }
    }

    /// Run one SCSI command through the bulk-only transport of `device` and
    /// return how many data bytes the device moved. The CBW goes out first,
    /// then the data stage when the command has one, then the CSW;
    /// `usb_msc::Exchange` builds the CBW, checks the data stage and checks the
    /// CSW, so every error path is decided in one place. A data stage that
    /// succeeded is copied into `out`.
    fn msc_command(
        &mut self,
        device: usize,
        command: usb_msc::Command,
        out: &mut [u8],
    ) -> Result<usize, usb_msc::Error> {
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }
        if !self.msc_ready[device.min(MAX_DEVICES - 1)] {
            return Err(usb_msc::Error::Io);
        }
        if command.data_bytes > usb_msc::MAX_TRANSFER_BYTES {
            return Err(usb_msc::Error::Range);
        }
        let lun = self.msc_lun[device.min(MAX_DEVICES - 1)];
        let tag = self.msc_tag[device.min(MAX_DEVICES - 1)].wrapping_add(1).max(1);
        self.msc_tag[device.min(MAX_DEVICES - 1)] = tag;
        let exchange = Exchange::new(tag, lun, command.in_data, command.data_bytes);
        let cbw = exchange.cbw(command.bytes())?;
        let packet = device_page(ptr::addr_of_mut!(MSC_PACKET), device);
        // SAFETY: the packet page is driver-owned BSS, and 31 bytes fit before
        // the CSW slot at CSW_OFFSET.
        unsafe {
            ptr::copy_nonoverlapping(cbw.as_ptr(), packet as *mut u8, cbw.len());
        }
        match self.msc_bulk(device, false, packet, cbw.len(), MSC_TIMEOUT_US) {
            Link::Complete => {}
            Link::Timeout => return Err(usb_msc::Error::Timeout),
            Link::Stall => {
                self.msc_recover(device);
                return Err(usb_msc::Error::Stall);
            }
            _ => {
                return Err(if self.devices.attached(device) {
                    usb_msc::Error::Io
                } else {
                    usb_msc::Error::Removed
                })
            }
        }
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }

        if command.data_bytes > 0 {
            let data = device_page(ptr::addr_of_mut!(MSC_DATA), device);
            let link = self.msc_bulk(
                device,
                command.in_data,
                data,
                command.data_bytes as usize,
                MSC_TIMEOUT_US,
            );
            if let Err(error) = exchange.data(link) {
                // A stick that left its port between two stages is reported as
                // removed, not as a transfer failure.
                if !self.devices.attached(device) {
                    return Err(usb_msc::Error::Removed);
                }
                if error == usb_msc::Error::Stall {
                    self.msc_recover(device);
                }
                return Err(error);
            }
            if !self.devices.attached(device) {
                return Err(usb_msc::Error::Removed);
            }
            if command.in_data {
                let moved = (command.data_bytes as usize).min(out.len());
                // SAFETY: the controller wrote `moved` bytes into this device's
                // data page, and the loop stays inside that page.
                unsafe {
                    let mut index = 0usize;
                    while index < moved {
                        out[index] = ptr::read_volatile((data + index as u64) as *const u8);
                        index += 1;
                    }
                }
            }
        }

        let csw_address = packet + usb_msc::CSW_OFFSET as u64;
        match self.msc_bulk(device, true, csw_address, usb_msc::CSW_BYTES, MSC_TIMEOUT_US) {
            Link::Complete => {}
            Link::Timeout => return Err(usb_msc::Error::Timeout),
            Link::Stall => {
                self.msc_recover(device);
                return Err(usb_msc::Error::Stall);
            }
            Link::Short { moved } => {
                return Err(usb_msc::Error::ShortRead {
                    expected: usb_msc::CSW_BYTES as u32,
                    moved,
                })
            }
            Link::Failed => {
                return Err(if self.devices.attached(device) {
                    usb_msc::Error::Io
                } else {
                    usb_msc::Error::Removed
                })
            }
        }
        if !self.devices.attached(device) {
            return Err(usb_msc::Error::Removed);
        }
        let mut csw = [0u8; usb_msc::CSW_BYTES];
        // SAFETY: the controller wrote the CSW into the packet page and the
        // loop stays inside the array.
        unsafe {
            let mut index = 0usize;
            while index < csw.len() {
                csw[index] = ptr::read_volatile((csw_address + index as u64) as *const u8);
                index += 1;
            }
        }
        let moved = exchange.finish(&csw)?;
        Ok(moved as usize)
    }
}

fn tsc() -> u64 {
    // SAFETY: RDTSC is available on every x86-64 this kernel supports.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn elapsed_us(start: u64) -> u64 {
    let hz = cpu::info().tsc_hz.max(1);
    (tsc().wrapping_sub(start) as u128 * 1_000_000 / hz as u128) as u64
}

// ------------------------------ contexts ----------------------------------

fn write_context(base: u64, index: u16, words: &[u32; 8]) {
    let address = base + index as u64 * 32;
    for (offset, word) in words.iter().enumerate() {
        // SAFETY: contexts live in a page this driver owns; the index is the
        // Device Context Index and stays below the page's 32 slots.
        unsafe { ptr::write_volatile((address + offset as u64 * 4) as *mut u32, *word) };
    }
}

fn zero_page(page: *mut Page) {
    // SAFETY: the page is a valid, page-aligned BSS object owned by this driver.
    unsafe { (*page).0.fill(0) }
}

/// Build one input context. Context index 0 is the input control context, 1 is
/// the slot, and endpoint DCI `n` lives at `0x20 + n * 0x20`, which is index
/// `n + 1` in 32-byte units.
fn input_context(
    drop_flags: u32,
    add_flags: u32,
    slot: [u32; 8],
    ep0: Option<[u32; 8]>,
    ep_in: Option<(u16, [u32; 8])>,
) -> u64 {
    zero_page(ptr::addr_of_mut!(INPUT_CTX));
    let base = page_address(ptr::addr_of_mut!(INPUT_CTX));
    write_context(base, 0, &[drop_flags, add_flags, 0, 0, 0, 0, 0, 0]);
    write_context(base, 1, &slot);
    if let Some(words) = ep0 {
        write_context(base, 1 + EP0_DCI as u16, &words);
    }
    if let Some((index, words)) = ep_in {
        write_context(base, index, &words);
    }
    base
}

fn slot_context(speed: u8, entries: u8, port: u8, address: u8) -> [u32; 8] {
    [
        ((speed as u32) << 20) | ((entries as u32) << 27),
        (port as u32) << 16,
        0,
        address as u32,
        0,
        0,
        0,
        0,
    ]
}

fn endpoint_context(
    ep_type: u32,
    max_packet: u16,
    interval: u8,
    dequeue: u64,
    average_trb: u16,
) -> [u32; 8] {
    [
        (interval as u32) << 16,
        ((max_packet as u32) << 16) | (ep_type << 3) | (3 << 1),
        (dequeue as u32) | 1, // DCS: the dequeue pointer is valid
        (dequeue >> 32) as u32,
        average_trb as u32,
        0,
        0,
        0,
    ]
}

// --------------------------- descriptor scan ------------------------------

#[derive(Clone, Copy)]
struct HidInterface {
    config_value: u8,
    interface: u8,
    protocol: u8,
    endpoint: u8,
    max_packet: u16,
    interval: u8,
}

impl HidInterface {
    const EMPTY: HidInterface = HidInterface {
        config_value: 0,
        interface: 0,
        protocol: 0,
        endpoint: 0,
        max_packet: 0,
        interval: 0,
    };
}

fn descriptor_bytes(length: usize) -> &'static [u8] {
    let pointer = ptr::addr_of!(DATA) as *const u8;
    // SAFETY: the control transfer wrote `length` bytes into this page, and the
    // length is clamped to the page before the slice is built.
    unsafe { core::slice::from_raw_parts(pointer, length.min(4096)) }
}

/// The HID boot protocols this driver decodes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Keyboard,
    Mouse,
}

/// Walk a configuration descriptor for a HID boot interface.
///
/// Protocol 1 is the boot keyboard and protocol 2 is the boot mouse; a report
/// protocol interface (0) is left alone, because this driver decodes boot
/// reports only. A composite device keeps its keyboard interface and its mouse
/// interface is not used: one root port, one device, one role.
fn scan_configuration(bytes: &[u8]) -> Option<(HidInterface, Role)> {
    let mut config_value = 0u8;
    let mut current: Option<(u8, u8, u8)> = None; // number, subclass bits, protocol
    let mut keyboard = HidInterface::EMPTY;
    let mut mouse = HidInterface::EMPTY;
    let mut found_keyboard = false;
    let mut found_mouse = false;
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
                current = if class == 0x03 {
                    Some((number, subclass, protocol))
                } else {
                    None
                };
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
                        };
                        if subclass == 0x01 && protocol == 0x01 && !found_keyboard {
                            keyboard = entry;
                            found_keyboard = true;
                        } else if subclass == 0x01 && protocol == 0x02 && !found_mouse {
                            mouse = entry;
                            found_mouse = true;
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
    } else {
        None
    }
}

// ------------------------------ enumeration -------------------------------

fn controller() -> &'static mut Controller {
    // SAFETY: the kernel has one xHCI controller in this slice and only the
    // shell thread polls it; boot-time calls are sequential.
    unsafe { &mut *ptr::addr_of_mut!(CONTROLLER) }
}

static mut CONTROLLER: Controller = Controller::empty();

fn find_controller() -> Option<pci::Device> {
    let mut index = 0;
    while let Some(device) = pci::device(index) {
        if device.class == 0x0C && device.subclass == 0x03 && device.prog_if == 0x30 {
            return Some(device);
        }
        index += 1;
    }
    None
}

fn enable_bus_master(device: &pci::Device) {
    let command = pci::config_read_u16(device, 0x04).unwrap_or(0);
    // Memory space plus bus master: the controller DMAs its rings and contexts.
    let _ = pci::config_write_u16(device, 0x04, command | 0x0006);
}

fn reset_controller(ctl: &mut Controller) -> Result<u32, &'static str> {
    if ctl.status() & USBSTS_HCH == 0 {
        ctl.write32(ctl.op, USBCMD, ctl.usbcmd() & !USBCMD_RS);
        if ctl
            .wait_bits(ctl.op, USBSTS, USBSTS_HCH, true, RESET_TIMEOUT_US)
            .is_none()
        {
            return Err("USBCMD.RS did not stop the controller; USBSTS.HCH stayed 0");
        }
    }
    ctl.write32(ctl.op, USBCMD, USBCMD_HCRST);
    if ctl
        .wait_bits(ctl.op, USBSTS, USBSTS_CNR, false, RESET_TIMEOUT_US)
        .is_none()
    {
        return Err(
            "USBSTS.CNR (offset 0x04, bit 11) stayed 1 after HCRST; expected 0 within 100000 us",
        );
    }
    // Clear the reset latch and any stale status, then confirm the controller
    // is halted as the specification requires after a reset.
    ctl.write32(ctl.op, USBCMD, 0);
    ctl.write32(ctl.op, USBSTS, USBSTS_EINT | USBSTS_HCE);
    if ctl.status() & USBSTS_HCH == 0 {
        return Err("USBSTS.HCH (offset 0x04, bit 0) is 0 after reset; expected 1");
    }
    Ok(ctl.read32(ctl.op, USBSTS))
}

fn program_structures(ctl: &mut Controller, scratchpad: u32) -> Result<(), &'static str> {
    // Device Context Base Address Array: one 64-bit pointer per slot, index 0
    // reserved for the scratchpad array pointer.
    zero_page(ptr::addr_of_mut!(DCBAA));
    let mut device = 0usize;
    while device < MAX_DEVICES {
        zero_page(device_slot(ptr::addr_of_mut!(DEV_CTX), device));
        zero_page(device_slot(ptr::addr_of_mut!(EP0_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(EPIN_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_IN_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_OUT_RING), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_PACKET), device));
        zero_page(device_slot(ptr::addr_of_mut!(MSC_DATA), device));
        zero_page(device_slot(ptr::addr_of_mut!(REPORTS), device));
        device += 1;
    }
    write_trb(page_address(ptr::addr_of_mut!(CMD_RING)), 0, Trb::empty());
    for index in 0..CMD_TRBS {
        write_trb(
            page_address(ptr::addr_of_mut!(CMD_RING)),
            index,
            Trb::empty(),
        );
    }
    for index in 0..EVT_TRBS {
        write_trb(
            page_address(ptr::addr_of_mut!(EVT_RING)),
            index,
            Trb::empty(),
        );
    }
    ctl.cmd = Ring::new(CMD_TRBS);
    ctl.ep0 = [Ring::new(EP0_TRBS); MAX_DEVICES];
    ctl.epin = [Ring::new(EPIN_TRBS); MAX_DEVICES];
    ctl.msc_in = [Ring::new(MSC_TRBS); MAX_DEVICES];
    ctl.msc_out = [Ring::new(MSC_TRBS); MAX_DEVICES];
    // Command ring: the initial producer cycle state is one.
    write_trb(
        page_address(ptr::addr_of_mut!(CMD_RING)),
        CMD_TRBS - 1,
        Trb {
            param: page_address(ptr::addr_of_mut!(CMD_RING)),
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );

    if scratchpad > 0 {
        if scratchpad as usize > MAX_SCRATCHPAD {
            return Err("controller asks for more scratchpad pages than this driver owns");
        }
        let array = page_address(ptr::addr_of_mut!(SCRATCH_ARRAY));
        let mut index = 0usize;
        while index < scratchpad as usize {
            // SAFETY: `index` is below MAX_SCRATCHPAD, so the pointer stays
            // inside the scratchpad page array, and the array page holds one
            // 64-bit pointer per entry.
            let page =
                unsafe { page_address((ptr::addr_of_mut!(SCRATCH) as *mut Page).add(index)) };
            unsafe { ptr::write_volatile((array + index as u64 * 8) as *mut u64, page) };
            index += 1;
        }
        // SAFETY: DCBAA index 0 is the scratchpad array pointer by definition.
        unsafe { ptr::write_volatile(page_address(ptr::addr_of_mut!(DCBAA)) as *mut u64, array) };
    }

    ctl.write64(ctl.op, DCBAAP, page_address(ptr::addr_of_mut!(DCBAA)));
    ctl.write32(ctl.op, CONFIG, ctl.max_slots as u32);
    ctl.write32(ctl.op, DNCTRL, 0);

    // Event Ring Segment Table: one segment of EVT_TRBS TRBs.
    let erst = page_address(ptr::addr_of_mut!(ERST));
    // SAFETY: the ERST page is driver-owned and one entry is used.
    unsafe {
        ptr::write_volatile(erst as *mut u64, page_address(ptr::addr_of_mut!(EVT_RING)));
        ptr::write_volatile((erst + 8) as *mut u32, EVT_TRBS as u32);
        ptr::write_volatile((erst + 12) as *mut u32, 0);
    }
    ctl.write32(ctl.rt, ERSTSZ, 1);
    ctl.write64(ctl.rt, ERSTBA, erst);
    // Interrupts stay masked; the shell thread polls the event ring.
    ctl.write32(ctl.rt, IMAN, 2);
    ctl.erase_events();
    Ok(())
}

fn start_controller(ctl: &mut Controller) -> Result<u64, &'static str> {
    let command = ctl.usbcmd();
    ctl.write32(ctl.op, USBCMD, command | USBCMD_RS);
    match ctl.wait_bits(ctl.op, USBSTS, USBSTS_HCH, false, RUN_TIMEOUT_US) {
        Some(elapsed) => {
            if ctl.status() & USBSTS_HCE != 0 {
                return Err("USBSTS.HCE (offset 0x04, bit 12) is set after USBCMD.RS");
            }
            Ok(elapsed)
        }
        None => Err("USBCMD.RS was set but USBSTS.HCH stayed 1; controller never reached RUNNING"),
    }
}

fn port_reset(ctl: &mut Controller, port: u8) -> Result<(u32, u8), &'static str> {
    let offset = ctl.port_offset(port);
    let mut status = ctl.read32(ctl.op, offset);
    if status & PORTSC_CCS == 0 {
        ctl.write32(
            ctl.op,
            offset,
            (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
        );
        return Err("no device connected");
    }
    if status & PORTSC_PP == 0 {
        ctl.write32(ctl.op, offset, (status & PORTSC_PRESERVE) | PORTSC_PP);
        status |= PORTSC_PP;
    }
    // Clear stale change bits first, or a leftover PRC would satisfy the wait
    // below before this reset had done anything.
    ctl.write32(
        ctl.op,
        offset,
        (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
    );
    ctl.write32(ctl.op, offset, (status & PORTSC_PRESERVE) | PORTSC_PR);
    if ctl
        .wait_bits(ctl.op, offset, PORTSC_PRC, true, PORT_TIMEOUT_US)
        .is_none()
    {
        return Err("PORTSC.PRC (offset 0x402+16*(port-1), bit 21) never set after a port reset");
    }
    status = ctl.read32(ctl.op, offset);
    ctl.write32(
        ctl.op,
        offset,
        (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
    );
    if status & PORTSC_CCS == 0 {
        return Err("device disconnected during the port reset");
    }
    if status & PORTSC_PED == 0 {
        return Err("port enabled bit is 0 after the port reset");
    }
    if status & PORTSC_OCA != 0 {
        return Err("port reports an over-current condition");
    }
    let speed = ((status & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT) as u8;
    Ok((status, speed))
}

fn enable_slot(ctl: &mut Controller) -> Result<u8, &'static str> {
    let (code, slot) = ctl.command(Trb {
        param: 0,
        status: 0,
        control: TRB_ENABLE_SLOT << TRB_TYPE_SHIFT,
    })?;
    if code != CC_SUCCESS || slot == 0 {
        return Err("Enable Slot did not return a slot id");
    }
    Ok(slot)
}

fn address_device(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
) -> Result<u8, &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let ep0_ring = device_page(ptr::addr_of_mut!(EP0_RING), index);
    let device_ctx = device_page(ptr::addr_of_mut!(DEV_CTX), index);
    // The output device context for this slot must be blank, and the array must
    // point at it; otherwise the controller has nowhere to put the slot state.
    zero_page(device_slot(ptr::addr_of_mut!(DEV_CTX), index));
    // SAFETY: `slot` is the id Enable Slot returned, so it is below MaxSlots and
    // inside the DCBAA page.
    unsafe {
        ptr::write_volatile(
            (page_address(ptr::addr_of_mut!(DCBAA)) + slot as u64 * 8) as *mut u64,
            device_ctx,
        )
    };
    ctl.ep0[index] = Ring::new(EP0_TRBS);
    write_trb(
        ep0_ring,
        EP0_TRBS - 1,
        Trb {
            param: ep0_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    let max_packet: u16 = match speed {
        2 | 1 => 8, // low and full speed
        3 => 64,    // high speed
        _ => 512,   // super speed
    };
    let slot_ctx = slot_context(speed, 1, port, 0);
    let ep0_ctx = endpoint_context(EP_TYPE_CONTROL, max_packet, 0, ep0_ring, 8);
    let context = input_context(0, 0b11, slot_ctx, Some(ep0_ctx), None);
    let (code, completed_slot) = ctl.command(Trb {
        param: context,
        status: 0,
        control: (TRB_ADDRESS_DEVICE << TRB_TYPE_SHIFT) | ((slot as u32) << 24),
    })?;
    if code != CC_SUCCESS {
        return Err("Address Device failed");
    }
    if completed_slot != 0 && completed_slot != slot {
        return Err("Address Device completed for the wrong slot");
    }
    // The controller writes the assigned address into the output slot context.
    // SAFETY: the controller wrote the slot context at offset 0 of the page
    // registered in the DCBAA; DW3 bits 7:0 hold the device address.
    let address = unsafe { ptr::read_volatile((device_ctx + 12) as *const u32) } as u8;
    if address == 0 {
        return Err("Address Device completed but the slot context holds no address");
    }
    Ok(address)
}

fn reset_device(ctl: &mut Controller, slot: u8) -> Result<(), &'static str> {
    let (code, _) = ctl.command(Trb {
        param: 0,
        status: 0,
        control: (TRB_RESET_DEVICE << TRB_TYPE_SHIFT) | ((slot as u32) << 24),
    })?;
    if code != CC_SUCCESS {
        return Err("Reset Device failed on a USB 2 port");
    }
    Ok(())
}

// ----------------------------- mass storage --------------------------------

/// What the boot log, the `usb` command and the block layer can say about one
/// stick. There is one record per device index, so a second stick never
/// overwrites the first one's geometry, and a removed stick keeps its record
/// with `state` "gone".
#[derive(Clone, Copy)]
pub struct StorageInfo {
    /// A stick was found on this device, whether or not it still works.
    pub present: bool,
    /// True while the stick is still in its port and answers commands.
    pub ready: bool,
    /// Device index in the controller's per-device table.
    pub device: u8,
    pub port: u8,
    pub slot: u8,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
    pub removable: bool,
    pub max_lun: u8,
    pub lun: u8,
    /// Logical block length the device reported. The block layer needs 512.
    pub block_bytes: u32,
    /// Last addressable logical block, from READ CAPACITY(10).
    pub last_lba: u32,
    /// Whole 512-byte sectors on the medium.
    pub sectors: u64,
    pub state: &'static str,
    pub error: &'static str,
}

impl StorageInfo {
    const EMPTY: StorageInfo = StorageInfo {
        present: false,
        ready: false,
        device: NO_DEVICE,
        port: 0,
        slot: 0,
        vendor: [0; 8],
        product: [0; 16],
        revision: [0; 4],
        removable: false,
        max_lun: 0,
        lun: 0,
        block_bytes: 0,
        last_lba: 0,
        sectors: 0,
        state: "not initialised",
        error: "no USB mass storage device",
    };
}

static mut STORAGE: [StorageInfo; MAX_DEVICES] = [StorageInfo::EMPTY; MAX_DEVICES];

/// Every stick record the controller holds, in device order.
pub fn storages() -> [StorageInfo; MAX_DEVICES] {
    // SAFETY: written during boot and on removal, then copied out for
    // diagnostics.
    unsafe { STORAGE }
}

/// The record of one device index.
pub fn storage_of(device: usize) -> StorageInfo {
    let all = storages();
    all[device.min(MAX_DEVICES - 1)]
}

/// The stick the block layer talks to: the first one that is still ready,
/// otherwise the first one that was found, so the shell can say why it is not
/// readable. `None` when no stick was found at all.
pub fn storage() -> Option<StorageInfo> {
    let all = storages();
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if all[index].present && all[index].ready {
            return Some(all[index]);
        }
        index += 1;
    }
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if all[index].present {
            return Some(all[index]);
        }
        index += 1;
    }
    None
}

pub fn storage_present() -> bool {
    matches!(storage(), Some(info) if info.present)
}

/// Record that the stick at `device` failed a probe or a transfer. The record
/// keeps its slot, port and geometry so the shell can still name the stick.
fn storage_fail(device: usize, error: &'static str) {
    let index = device.min(MAX_DEVICES - 1);
    let entry = controller().devices.get(index).copied();
    // SAFETY: single-threaded boot path, and the transport is not usable after
    // a failed command.
    unsafe {
        let record = &mut STORAGE[index];
        record.present = true;
        record.ready = false;
        record.device = index as u8;
        if let Some(entry) = entry {
            record.port = entry.port;
            record.slot = entry.slot;
        }
        record.state = "failed";
        record.error = error;
    }
    kprintln!("[ xhci ] storage     {}", error);
}

/// Record that the stick at `device` left its port. Every later read fails with
/// the reason instead of waiting for a device that is not there.
fn mark_storage_gone(device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    // SAFETY: single-threaded polling path.
    unsafe {
        let record = &mut STORAGE[index];
        if record.present {
            record.ready = false;
            record.slot = 0;
            record.state = "gone";
            record.error = "the device was removed";
        }
    }
}

/// A mass-storage interface with one bulk IN and one bulk OUT endpoint.
#[derive(Clone, Copy)]
struct MscInterface {
    config_value: u8,
    interface: u8,
    in_address: u8,
    in_max_packet: u16,
    out_address: u8,
    out_max_packet: u16,
}

impl MscInterface {
    /// Bulk packets are 512 bytes at high speed and at super speed, and up to
    /// 64 bytes at full speed. A descriptor that says zero is treated as the
    /// smallest value the speed allows.
    fn packet(&self, speed: u8) -> (u16, u16) {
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
fn scan_storage(bytes: &[u8]) -> Option<MscInterface> {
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

/// One byte of a device's mass-storage data page.
fn msc_data_byte(device: usize, offset: usize) -> u8 {
    let address = device_page(ptr::addr_of_mut!(MSC_DATA), device) + offset as u64;
    // SAFETY: the caller keeps `offset` inside the 4096-byte page.
    unsafe { ptr::read_volatile(address as *const u8) }
}

/// One stick as the block layer sees it: its device index in the controller's
/// per-device arrays. The rings, the data page and the slot all come from that
/// index, so two sticks never share transport state.
struct Stick {
    device: usize,
}

impl usb_block::Transport for Stick {
    fn execute(
        &mut self,
        command: usb_msc::Command,
        out: &mut [u8],
    ) -> Result<usize, usb_msc::Error> {
        controller().msc_command(self.device, command, out)
    }

    fn reset(&mut self) -> Result<(), usb_msc::Error> {
        controller().msc_recover(self.device);
        Ok(())
    }

    fn attached(&self) -> bool {
        controller().devices.attached(self.device)
    }
}

fn controller_geometry(info: &StorageInfo) -> Geometry {
    Geometry {
        last_lba: info.last_lba,
        block_bytes: info.block_bytes,
        sectors: info.sectors,
        removable: info.removable,
        vendor: info.vendor,
        product: info.product,
        revision: info.revision,
    }
}

fn configure_endpoint(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    endpoint: &HidInterface,
) -> Result<u8, &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let ep_ring = device_page(ptr::addr_of_mut!(EPIN_RING), index);
    ctl.epin[index] = Ring::new(EPIN_TRBS);
    write_trb(
        ep_ring,
        EPIN_TRBS - 1,
        Trb {
            param: ep_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    let ep_number = endpoint.endpoint & 0x0F;
    let dci = ep_number * 2 + 1; // interrupt IN endpoints take odd indices
    let slot_ctx = slot_context(speed, dci, port, address);
    let ep_ctx = endpoint_context(
        EP_TYPE_INTERRUPT_IN,
        endpoint.max_packet,
        endpoint.interval,
        ep_ring,
        endpoint.max_packet,
    );
    let add = 1u32 | (1u32 << dci);
    let context = input_context(0, add, slot_ctx, None, Some((1 + dci as u16, ep_ctx)));
    let (code, _) = ctl.command(Trb {
        param: context,
        status: 0,
        control: (TRB_CONFIGURE_ENDPOINT << TRB_TYPE_SHIFT) | ((slot as u32) << 24),
    })?;
    if code != CC_SUCCESS {
        return Err("Configure Endpoint failed");
    }
    Ok(dci)
}

/// Arm the interrupt IN endpoint of `device` on its next report buffer. Only a
/// HID device gets here: a storage device has no interrupt endpoint, and
/// arming one would make its transfer event arrive while the transport is
/// waiting for a bulk stage.
fn arm_endpoint(ctl: &mut Controller, device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    let Some(entry) = ctl.devices.get(index).copied() else {
        return;
    };
    if !ctl.ready || !entry.attached || entry.slot == 0 || !entry.kind.arms_interrupt() {
        return;
    }
    let report = ctl.report_index[index] % REPORT_BUFFERS as u8;
    ctl.armed_report[index] = report;
    let buffer =
        device_page(ptr::addr_of_mut!(REPORTS), index) + report as u64 * REPORT_BYTES as u64;
    ctl.queue_report(
        index,
        Trb {
            param: buffer,
            status: REPORT_BYTES as u32,
            control: TRB_IOC | TRB_ISP | (TRB_NORMAL << TRB_TYPE_SHIFT),
        },
    );
    ctl.armed[index] = true;
    ctl.doorbell(entry.slot, entry.dci);
}

/// Configure the two bulk endpoints of a mass-storage interface in one input
/// context. The slot context records the highest device context index in use.
/// Each device has its own bulk rings, so two sticks never share a producer.
fn configure_bulk(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    iface: &MscInterface,
) -> Result<(u8, u8), &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    let (in_max_packet, out_max_packet) = iface.packet(speed);
    let in_ring = device_page(ptr::addr_of_mut!(MSC_IN_RING), index);
    let out_ring = device_page(ptr::addr_of_mut!(MSC_OUT_RING), index);
    ctl.msc_in[index] = Ring::new(MSC_TRBS);
    ctl.msc_out[index] = Ring::new(MSC_TRBS);
    write_trb(
        in_ring,
        MSC_TRBS - 1,
        Trb {
            param: in_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    write_trb(
        out_ring,
        MSC_TRBS - 1,
        Trb {
            param: out_ring,
            status: 0,
            control: TRB_TC | (TRB_LINK << TRB_TYPE_SHIFT) | TRB_CYCLE,
        },
    );
    // Bulk IN endpoints take odd device context indices, bulk OUT even ones.
    let dci_in = (iface.in_address & 0x0F) * 2 + 1;
    let dci_out = (iface.out_address & 0x0F) * 2;
    let entries = dci_in.max(dci_out);
    let slot_ctx = slot_context(speed, entries, port, address);
    let in_ctx = endpoint_context(
        EP_TYPE_BULK_IN,
        in_max_packet,
        0,
        in_ring,
        in_max_packet,
    );
    let out_ctx = endpoint_context(
        EP_TYPE_BULK_OUT,
        out_max_packet,
        0,
        out_ring,
        out_max_packet,
    );
    zero_page(ptr::addr_of_mut!(INPUT_CTX));
    let base = page_address(ptr::addr_of_mut!(INPUT_CTX));
    let add = 1u32 | (1u32 << dci_in) | (1u32 << dci_out);
    write_context(base, 0, &[0, add, 0, 0, 0, 0, 0, 0]);
    write_context(base, 1, &slot_ctx);
    write_context(base, 1 + dci_in as u16, &in_ctx);
    write_context(base, 1 + dci_out as u16, &out_ctx);
    let (code, _) = ctl.command(Trb {
        param: base,
        status: 0,
        control: (TRB_CONFIGURE_ENDPOINT << TRB_TYPE_SHIFT) | ((slot as u32) << 24),
    })?;
    if code != CC_SUCCESS {
        return Err("Configure Endpoint failed for the bulk endpoints");
    }
    Ok((dci_in, dci_out))
}

/// Set up the bulk-only transport on an addressed mass-storage interface:
/// reset, Get Max LUN, TEST UNIT READY, INQUIRY and READ CAPACITY. The first
/// three can fail on a device that has no medium; those results are logged and
/// the ones the block layer needs decide whether the stick is usable.
fn enumerate_storage(
    ctl: &mut Controller,
    device: usize,
    slot: u8,
    speed: u8,
    port: u8,
    address: u8,
    iface: &MscInterface,
) -> Result<(), &'static str> {
    let index = device.min(MAX_DEVICES - 1);
    ctl.control(
        device,
        usb_msc::set_configuration_setup(iface.config_value),
        0,
        0,
        false,
    )?;
    kprintln!(
        "[ xhci ] config      set to {} | interface {} | class 8/6/0x50 | bulk IN 0x{:02x} | bulk OUT 0x{:02x}",
        iface.config_value,
        iface.interface,
        iface.in_address,
        iface.out_address
    );

    let (dci_in, dci_out) = configure_bulk(ctl, device, slot, speed, port, address, iface)?;
    ctl.devices.set_bulk(
        device,
        dci_in,
        dci_out,
        iface.in_address,
        iface.out_address,
        iface.interface,
    );
    ctl.msc_ready[index] = true;

    // The transport starts with a reset, and the halt is cleared on both bulk
    // endpoints because the previous owner of the port may have left them
    // halted.
    if let Err(error) = ctl.msc_control(
        device,
        usb_msc::bot_reset_setup(iface.interface as u16),
        0,
        false,
    ) {
        ctl.msc_ready[index] = false;
        storage_fail(device, error);
        return Err(error);
    }
    let mut maximum_lun = 0u8;
    match ctl.msc_control(
        device,
        usb_msc::get_max_lun_setup(iface.interface as u16),
        1,
        true,
    ) {
        Ok(1) => maximum_lun = msc_data_byte(device, 0) & 0x0F,
        // A device that refuses the request has LUN 0 only, which is all this
        // driver uses.
        Ok(_) | Err(_) => {}
    }
    ctl.msc_lun[index] = 0;

    if let Err(error) = ctl.msc_command(device, usb_msc::test_unit_ready(), &mut []) {
        kprintln!("[ xhci ] storage     TEST UNIT READY failed: {}", error.as_str());
        let mut sense = [0u8; usb_msc::SENSE_BYTES];
        if ctl
            .msc_command(
                device,
                usb_msc::request_sense(usb_msc::SENSE_BYTES as u8),
                &mut sense,
            )
            .is_ok()
        {
            if let Some((key, code, qualifier)) = usb_msc::sense_key(&sense) {
                kprintln!(
                    "[ xhci ] storage     sense key {:#04x} | asc {:#04x} | ascq {:#04x}",
                    key,
                    code,
                    qualifier
                );
            }
        }
    }

    // INQUIRY and READ CAPACITY are the two answers the block layer needs: the
    // names for the log and the geometry for the reads.
    let mut stick = Stick { device };
    let geometry = match usb_block::probe(&mut stick) {
        Ok(geometry) => geometry,
        Err(error) => {
            ctl.msc_ready[index] = false;
            let gone = error == usb_msc::Error::Removed;
            let message = if gone {
                "the device was removed"
            } else {
                error.as_str()
            };
            storage_fail(device, message);
            return Err(message);
        }
    };
    if !geometry.sector_ok() {
        kprintln!(
            "[ xhci ] storage     block length {} is not 512 bytes; the block layer will refuse it",
            geometry.block_bytes
        );
    }

    // SAFETY: single-threaded boot path; the record is read by the shell and
    // the block layer after.
    unsafe {
        STORAGE[index] = StorageInfo {
            present: true,
            ready: true,
            device: index as u8,
            port,
            slot,
            vendor: geometry.vendor,
            product: geometry.product,
            revision: geometry.revision,
            removable: geometry.removable,
            max_lun: maximum_lun,
            lun: 0,
            block_bytes: geometry.block_bytes,
            last_lba: geometry.last_lba,
            sectors: geometry.sectors,
            state: "ready",
            error: "ok",
        };
    }
    Ok(())
}

/// Read `blocks` whole blocks at `lba` into `out` from the stick the block
/// layer uses. The transport moves at most one page per command, so a longer
/// request becomes several commands, each bounded by its own deadline. A stick
/// that left its port is marked gone here and every later read fails with the
/// reason. Reading only: there is no write path.
pub fn storage_read(lba: u64, blocks: u32, out: &mut [u8]) -> Result<(), &'static str> {
    let Some(info) = storage() else {
        return Err("no USB mass storage device");
    };
    if !info.ready {
        return Err(match info.state {
            "gone" => "the stick was removed",
            _ => "the USB stick is not ready",
        });
    }
    let device = info.device as usize;
    let geometry = controller_geometry(&info);
    let mut stick = Stick { device };
    match usb_block::read(&mut stick, &geometry, lba, blocks, out) {
        Ok(()) => Ok(()),
        Err(usb_msc::Error::Removed) => {
            controller().msc_ready[device.min(MAX_DEVICES - 1)] = false;
            mark_storage_gone(device);
            Err("the stick was removed")
        }
        Err(error) => Err(error.as_str()),
    }
}

// --------------------------------- init -----------------------------------

/// Bring up the first xHCI controller and every device on its root ports.
/// Every outcome, including "no controller", is printed here so `main.rs` only
/// makes the call.
pub fn init() -> Info {
    let device = match find_controller() {
        Some(device) => device,
        None => {
            set_state("no controller");
            fail("no xHCI function (class 0x0C/0x03/0x30) in the PCI device list");
            return info();
        }
    };

    // SAFETY: single-threaded boot path; the controller state is only used by
    // the shell thread afterwards.
    let ctl = controller();
    *ctl = Controller::empty();

    let bar = device.bars[0] & !0xF;
    unsafe {
        INFO.found = true;
        INFO.bus = device.bus;
        INFO.device = device.device;
        INFO.function = device.function;
        INFO.bar = bar;
    }
    if device.bar_io[0] || bar == 0 {
        set_state("no register window");
        fail("xHCI BAR0 is not a memory BAR");
        return info();
    }
    enable_bus_master(&device);
    // The capability block is the first page; the rest is mapped after the
    // controller has told us how large it is.
    if !paging::map_mmio(bar, CONFIG_BYTES as usize) {
        set_state("not mapped");
        fail("xHCI register window could not be mapped uncached");
        return info();
    }

    let base = bar;
    let caplength = (ctl.read32(base, CAPLENGTH) & 0xFF) as u64;
    let hcsparams1 = ctl.read32(base, HCSPARAMS1);
    let max_slots = (hcsparams1 & 0xFF) as u8;
    let max_intrs = ((hcsparams1 >> 8) & 0xFF) as u8;
    let ports = ((hcsparams1 >> 16) & 0xFF) as u8;
    let hcsparams2 = ctl.read32(base, HCSPARAMS2);
    let scratchpad = (hcsparams2 >> 16) & 0x1F | (((hcsparams2 >> 21) & 0x1F) << 5);
    let dboff = ctl.read32(base, DBOFF) as u64;
    let rtsoff = ctl.read32(base, RTSOFF) as u64;
    let version = ctl.read32(base, HCIVERSION) as u16;
    let op = base + caplength;
    let rt = base + rtsoff;
    let db = base + dboff;

    let needed = core::cmp::max(
        core::cmp::max(rt + 0x40, db + (max_slots as u64 + 1) * 4),
        PORT_BASE + ports as u64 * PORT_STRIDE + 0x10,
    );
    let needed = (needed + 0xFFF) & !0xFFF;
    if needed > CONFIG_BYTES
        && !paging::map_mmio(base + CONFIG_BYTES, (needed - CONFIG_BYTES) as usize)
    {
        set_state("not mapped");
        fail("xHCI register window above the first page could not be mapped");
        return info();
    }

    ctl.base = base;
    ctl.op = op;
    ctl.rt = rt;
    ctl.db = db;
    ctl.max_slots = max_slots.max(1);
    ctl.ports = ports;
    unsafe {
        INFO.version = version;
        INFO.max_slots = max_slots;
        INFO.max_intrs = max_intrs;
        INFO.ports = ports;
        INFO.scratchpad = scratchpad;
    }

    kprintln!(
        "[ xhci ] controller  {:02x}:{:02x}.{} | BAR0 {:#x} | version {:#06x} | {} slots | {} ports | {} interrupts | scratchpad {}",
        device.bus,
        device.device,
        device.function,
        base,
        version,
        max_slots,
        ports,
        max_intrs,
        scratchpad
    );

    let status = match reset_controller(ctl) {
        Ok(status) => status,
        Err(error) => {
            set_state("reset failed");
            fail(error);
            return info();
        }
    };
    let halted = status & USBSTS_HCH != 0;
    unsafe {
        INFO.reset = true;
    }
    kprintln!(
        "[ xhci ] reset       HCRST done | USBSTS {:#x} | halted={} | CNR={}",
        status,
        if halted { "yes" } else { "no" },
        if status & USBSTS_CNR != 0 {
            "yes"
        } else {
            "no"
        }
    );

    if let Err(error) = program_structures(ctl, scratchpad) {
        set_state("structures failed");
        fail(error);
        return info();
    }
    kprintln!(
        "[ xhci ] memory      command ring {:#x} | event ring {:#x} | ERST {:#x} | DCBAA {:#x}",
        page_address(ptr::addr_of_mut!(CMD_RING)),
        page_address(ptr::addr_of_mut!(EVT_RING)),
        page_address(ptr::addr_of_mut!(ERST)),
        page_address(ptr::addr_of_mut!(DCBAA))
    );

    let elapsed = match start_controller(ctl) {
        Ok(elapsed) => elapsed,
        Err(error) => {
            set_state("not running");
            fail(error);
            return info();
        }
    };
    ctl.ready = true;
    unsafe {
        INFO.running = true;
    }
    kprintln!(
        "[ xhci ] running     USBCMD.RS=1 after {} us | HCH=0 | USBSTS {:#x}",
        elapsed,
        ctl.status()
    );

    set_state("running");

    let mut port = 1u8;
    let mut connected = 0u8;
    while port <= ctl.ports {
        let status = ctl.read32(ctl.op, ctl.port_offset(port));
        if status & PORTSC_CCS != 0 {
            connected += 1;
            kprintln!(
                "[ xhci ] port {}      connected | speed {} | PLS {} | power {}",
                port,
                (status & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT,
                (status & PORTSC_PLS_MASK) >> 5,
                if status & PORTSC_PP != 0 { "on" } else { "off" }
            );
            match attach_port(ctl, port) {
                Ok(Some(_)) => {}
                Ok(None) => {
                    kprintln!(
                        "[ xhci ] port {}      no HID boot keyboard, boot mouse or mass-storage interface on this port",
                        port
                    );
                }
                Err(error) => {
                    fail(error);
                }
            }
        }
        port += 1;
    }

    // The class change: the keyboard and the mouse are armed only now, after
    // every root port was probed. Each interrupt IN transfer stays pending, and
    // its event arriving in the middle of a storage wait would be taken by the
    // wrong caller. Storage devices are never armed: their bulk rings are only
    // used while one command is in flight.
    let arm = ctl.devices.to_arm();
    let mut armed = 0usize;
    while armed < arm.count {
        let device = arm.devices[armed] as usize;
        arm_endpoint(ctl, device);
        armed += 1;
    }
    ctl.keyboard = match ctl.devices.first_of(Kind::Keyboard) {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };
    ctl.mouse_device = match ctl.devices.first_of(Kind::Mouse) {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };

    if connected == 0 {
        set_state("running, no device");
        kprintln!("[ xhci ] ports       no device attached to any root port");
    } else if ctl.keyboard == NO_DEVICE && ctl.mouse_device == NO_DEVICE && !storage_present() {
        set_state("running, no HID device");
        kprintln!("[ xhci ] hid         no HID boot keyboard, no boot mouse and no mass storage on any root port");
    } else if ctl.keyboard == NO_DEVICE {
        set_state("running, no keyboard");
        kprintln!("[ xhci ] hid         no HID boot keyboard found; serial and PS/2 stay in charge");
    } else if ctl.mouse_device == NO_DEVICE && !storage_present() {
        set_state("keyboard armed, no mouse");
        kprintln!("[ xhci ] hid         no HID boot mouse found; the keyboard keeps working");
    } else {
        set_state("keyboard and mouse armed");
    }
    // The boot summary line for a machine without a stick, and nothing when a
    // stick was found: its geometry is already in the `storage` line above.
    usb_storage::init();
    info()
}

/// What one attached root port turned out to be, plus the device index the
/// caller uses for the rest of the port scan.
struct Attachment {
    device: usize,
    kind: Kind,
}

/// Reset one root port, address the device, read its descriptors and set up the
/// one interface this driver serves: a HID boot keyboard, a HID boot mouse or a
/// mass-storage interface with the bulk-only transport. A port carries one
/// device, so the configuration descriptor decides which path runs.
fn attach_port(ctl: &mut Controller, port: u8) -> Result<Option<Attachment>, &'static str> {
    let (_status, speed) = port_reset(ctl, port)?;
    unsafe {
        INFO.speed = speed;
    }
    kprintln!(
        "[ xhci ] port {}      reset complete | speed {} | PED=1",
        port,
        speed
    );

    // The entry index is the device index: it picks the device context page,
    // the endpoint-0 ring, the report page and the bulk rings for this device.
    let Some(device) = ctl.devices.claim(port) else {
        return Err("more USB devices than this driver tracks (MAX_DEVICES)");
    };
    match attach_device(ctl, device, port, speed) {
        Ok(Some(attachment)) => Ok(Some(attachment)),
        Ok(None) => {
            release_device(ctl, device);
            Ok(None)
        }
        Err(error) => {
            // A device whose class is still unknown is not tracked; a storage
            // device that failed keeps its entry so `usb` can name it.
            let unknown = match ctl.devices.get(device) {
                Some(entry) => entry.kind == Kind::Pending,
                None => false,
            };
            if unknown {
                release_device(ctl, device);
            }
            Err(error)
        }
    }
}

fn release_device(ctl: &mut Controller, device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    ctl.armed[index] = false;
    ctl.msc_ready[index] = false;
    ctl.devices.release(index);
}

fn attach_device(
    ctl: &mut Controller,
    device: usize,
    port: u8,
    speed: u8,
) -> Result<Option<Attachment>, &'static str> {
    let slot = enable_slot(ctl)?;
    ctl.devices.set_slot(device, slot);
    let address = address_device(ctl, device, slot, speed, port)?;
    kprintln!(
        "[ xhci ] slot {}      enabled | device address {}",
        slot,
        address
    );

    // A USB 2 device needs the device-level reset after it has been addressed;
    // the port itself was reset before Address Device.
    if (1..=3).contains(&speed) {
        reset_device(ctl, slot)?;
    }

    let length = ctl.get_descriptor(device, 1, 18)?;
    if length < 18 {
        return Err("device descriptor came back short");
    }
    let descriptor = descriptor_bytes(length);
    let vendor = u16::from_le_bytes([descriptor[8], descriptor[9]]);
    let product = u16::from_le_bytes([descriptor[10], descriptor[11]]);
    kprintln!(
        "[ xhci ] device      {:04x}:{:04x} | USB {}.{} | EP0 max packet {} | {} configuration(s)",
        vendor,
        product,
        descriptor[3] >> 4,
        descriptor[3] & 0x0F,
        descriptor[7],
        descriptor[17]
    );

    let header = ctl.get_descriptor(device, 2, 9)?;
    if header < 9 {
        return Err("configuration descriptor header came back short");
    }
    let total =
        u16::from_le_bytes([descriptor_bytes(header)[2], descriptor_bytes(header)[3]]) as usize;
    if total < 9 || total > 512 {
        return Err("configuration descriptor reports an impossible length");
    }
    let read = ctl.get_descriptor(device, 2, total)?;
    let bytes = descriptor_bytes(read);

    // A HID boot interface wins over nothing else on this port, a mass-storage
    // interface is the one other thing this driver speaks to, and everything
    // else (a hub, a report-protocol HID device) is one log line in the caller
    // and never armed.
    if let Some((interface, role)) = scan_configuration(bytes) {
        if interface.config_value == 0 {
            return Err("configuration descriptor has no usable configuration value");
        }
        let kind = match role {
            Role::Keyboard => Kind::Keyboard,
            Role::Mouse => Kind::Mouse,
        };
        ctl.devices.set_kind(device, kind);
        ctl.request(device, 0x09, interface.config_value as u16, 0, 0)?;
        kprintln!(
            "[ xhci ] config      set to {} | interface {} | protocol {} ({})",
            interface.config_value,
            interface.interface,
            interface.protocol,
            if role == Role::Keyboard {
                "boot keyboard"
            } else {
                "boot mouse"
            }
        );

        // Boot protocol, then an indefinite idle period: the device reports
        // only when its state changes, which is what the polled path expects.
        // The mouse sends one three-byte report per change, the keyboard eight.
        ctl.class_request(device, 0x0B, 0, interface.interface as u16)?;
        ctl.class_request(device, 0x0A, 0, interface.interface as u16)?;

        let dci = configure_endpoint(ctl, device, slot, speed, port, address, &interface)?;
        ctl.devices.set_interrupt(device, dci);
        kprintln!(
            "[ xhci ] endpoint    0x{:02x} IN | DCI {} | max packet {} | interval {} | ring {:#x}",
            interface.endpoint,
            dci,
            interface.max_packet,
            interface.interval,
            device_page(ptr::addr_of_mut!(EPIN_RING), device)
        );
        if role == Role::Keyboard {
            unsafe {
                INFO.keyboard = true;
                INFO.keyboard_port = port;
                INFO.vendor = vendor;
                INFO.product = product;
                INFO.address = address;
                INFO.endpoint = interface.endpoint;
                INFO.endpoint_mps = interface.max_packet;
                INFO.interval = interface.interval;
            }
            kprintln!(
                "[ xhci ] keyboard    slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
                slot,
                address,
                vendor,
                product,
                interface.endpoint,
                interface.max_packet,
                interface.interval
            );
        } else {
            unsafe {
                INFO.mouse = true;
                INFO.mouse_port = port;
                INFO.mouse_address = address;
                INFO.mouse_endpoint = interface.endpoint;
                INFO.mouse_endpoint_mps = interface.max_packet;
                INFO.mouse_interval = interface.interval;
                INFO.mouse_vendor = vendor;
                INFO.mouse_product = product;
            }
            kprintln!(
                "[ xhci ] mouse       slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
                slot,
                address,
                vendor,
                product,
                interface.endpoint,
                interface.max_packet,
                interface.interval
            );
        }
        return Ok(Some(Attachment { device, kind }));
    }

    if let Some(msc) = scan_storage(bytes) {
        ctl.devices.set_kind(device, Kind::Storage);
        enumerate_storage(ctl, device, slot, speed, port, address, &msc)?;
        let info = storage_of(device);
        if info.ready {
            let vendor_text =
                core::str::from_utf8(usb_msc::trimmed(&info.vendor)).unwrap_or("?");
            let product_text =
                core::str::from_utf8(usb_msc::trimmed(&info.product)).unwrap_or("?");
            kprintln!(
                "[ xhci ] storage     {} {} | port {} | slot {} | LUN {} of {} | {} blocks x {} bytes | {} MiB",
                vendor_text,
                product_text,
                port,
                info.slot,
                info.lun,
                info.max_lun,
                info.sectors,
                info.block_bytes,
                info.sectors * info.block_bytes as u64 / (1024 * 1024)
            );
        }
        return Ok(Some(Attachment {
            device,
            kind: Kind::Storage,
        }));
    }

    Ok(None)
}

// ------------------------------- polling ----------------------------------

fn drain(ctl: &mut Controller) {
    while let Some(event) = ctl.poll_event() {
        match trb_type(&event) {
            EVT_TRANSFER => {
                let Some(device) =
                    ctl.devices.find(trb_event_slot(&event), trb_event_endpoint(&event))
                else {
                    continue;
                };
                if !ctl.armed[device] {
                    continue;
                }
                ctl.armed[device] = false;
                let code = event.status >> 24;
                if code != CC_SUCCESS && code != CC_SHORT_PACKET {
                    fail("interrupt IN transfer failed; the endpoint stays armed");
                    arm_endpoint(ctl, device);
                    continue;
                }
                // The residual count says how many of the REPORT_BYTES bytes the
                // device did not use: a boot mouse sends three, a keyboard eight.
                let residual = (event.status & 0x00FF_FFFF) as usize;
                let length = REPORT_BYTES.saturating_sub(residual).min(REPORT_BYTES);
                let buffer = device_page(ptr::addr_of_mut!(REPORTS), device)
                    + ctl.armed_report[device] as u64 * REPORT_BYTES as u64;
                let mut report = [0u8; REPORT_BYTES];
                let mut index = 0usize;
                while index < REPORT_BYTES {
                    // SAFETY: the buffer is inside this device's own report page
                    // and the controller wrote the report there.
                    let byte = (buffer + index as u64) as *const u8;
                    report[index] = unsafe { ptr::read_volatile(byte) };
                    index += 1;
                }
                if ctl.keyboard == device as u8 {
                    ctl.decoder.feed(&report);
                } else if let Some(mouse) = decode_mouse_report(&report[..length]) {
                    ctl.mouse.push(mouse);
                    ctl.mouse_live = true;
                    unsafe {
                        INFO.mouse_live = true;
                    }
                } else {
                    // Shorter than three bytes, or a report this driver cannot
                    // trust. Dropping it keeps the pointer where it is.
                    unsafe {
                        INFO.mouse_bad += 1;
                    }
                }
                ctl.report_index[device] = (ctl.report_index[device] + 1) % REPORT_BUFFERS as u8;
                arm_endpoint(ctl, device);
            }
            EVT_PORT_STATUS => {
                // A disconnect after boot ends that device only: a stick is
                // marked gone, so its reads fail and `usb` shows it, and a HID
                // device falls back to PS/2 and serial on the next read.
                ctl.port_event(&event);
            }
            _ => {}
        }
    }
}

/// One key byte from the USB keyboard, if it has delivered any.
pub fn try_read() -> Option<u8> {
    let ctl = controller();
    if !ctl.ready {
        return None;
    }
    if let Some(byte) = ctl.decoder.pop() {
        ctl.live = true;
        unsafe {
            INFO.live = true;
        }
        return Some(byte);
    }
    drain(ctl);
    if let Some(byte) = ctl.decoder.pop() {
        ctl.live = true;
        unsafe {
            INFO.live = true;
        }
        return Some(byte);
    }
    None
}

/// One decoded mouse report from the USB mouse, if it has delivered any.
///
/// Movement and button changes come out in the order the mouse sent them; a
/// short ring inside the controller holds the reports that arrived between two
/// calls. Reports shorter than three bytes are counted and dropped.
pub fn try_mouse() -> Option<MouseEvent> {
    let ctl = controller();
    if !ctl.ready || ctl.mouse_device == NO_DEVICE {
        return None;
    }
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe {
            INFO.mouse_live = true;
        }
        return Some(event);
    }
    drain(ctl);
    if let Some(event) = ctl.mouse.pop() {
        ctl.mouse_live = true;
        unsafe {
            INFO.mouse_live = true;
        }
        return Some(event);
    }
    None
}

/// True once this keyboard has produced at least one key byte. `input.rs` uses
/// it to decide whether USB outranks PS/2.
pub fn keyboard_live() -> bool {
    unsafe { CONTROLLER.live }
}

/// True when a HID boot keyboard is addressed and its endpoint is armed.
pub fn keyboard_armed() -> bool {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    ctl.ready && ctl.devices.first_of(Kind::Keyboard).is_some()
}

/// True once the USB mouse has produced at least one report.
pub fn mouse_live() -> bool {
    unsafe { CONTROLLER.mouse_live }
}

/// True when a HID boot mouse is addressed and its endpoint is armed.
pub fn mouse_armed() -> bool {
    // SAFETY: single-threaded polling path, as `controller()`.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    ctl.ready && ctl.devices.first_of(Kind::Mouse).is_some()
}

const CONFIG_BYTES: u64 = 4096;
