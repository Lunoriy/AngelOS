//! ANGEL USB — xHCI bring-up with a HID boot keyboard and a HID boot mouse.
//!
//! The PCI pass already listed the controllers; this module takes the first
//! xHCI function, maps its register window, resets it, gives it a command ring,
//! an event ring, a scratchpad array when it asks for one, and the doorbells.
//! It then walks the root ports, resets each one that has a device, addresses
//! the device, reads its descriptors and selects a HID boot-protocol interface:
//! protocol 1 is the keyboard, protocol 2 is the mouse. Each of them keeps one
//! interrupt IN endpoint armed. Key bytes come out of the same decode path the
//! PS/2 keyboard uses (`keymap.rs`); mouse reports become movement and button
//! events in `xhci_core.rs`, so the shell does not care which board is in the
//! machine.
//!
//! Every device owns its own context page, interrupt ring and report page, and
//! a transfer event is matched to its device by slot id and endpoint id. The
//! driver serves one keyboard and one mouse (`MAX_DEVICES`); a further device on
//! a root port is reported and ignored.
//!
//! Everything is polled: the controller runs with interrupts masked and the
//! shell thread drains the event ring. Every register wait has a deadline in
//! microseconds, so a controller that never answers costs one line in the boot
//! log and nothing else. There is no hot-plug handling after boot, no hub
//! support, no isochronous or bulk endpoints and no USB 3 link training retry
//! loop beyond the port reset itself.

use core::ptr;

use crate::cpu;
use crate::paging;
use crate::pci;
use crate::xhci_core::{
    command_completion, command_ring_crcr, command_trb_control, decode_mouse_report,
    event_trb_ready, register_window_bytes, wait_until, Consumer, Deadline, Decoder, MouseEvent,
    MouseQueue, Ring, PORT_BASE, PORT_STRIDE, REPORT_BYTES,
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

// Runtime register offsets from RTSOFF. The first 0x20 bytes are MFINDEX and
// reserved space; interrupter 0 starts at 0x20.
const IMAN: u64 = 0x20;
const ERSTSZ: u64 = 0x28;
const ERSTBA: u64 = 0x30;
const ERDP: u64 = 0x38;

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
const EP0_DCI: u8 = 1;

const CMD_TRBS: u16 = 32;
const EVT_TRBS: u16 = 256;
const EP0_TRBS: u16 = 32;
const EPIN_TRBS: u16 = 16;
const REPORT_BUFFERS: usize = 4;
const MAX_SCRATCHPAD: usize = 8;
/// Devices this driver serves: one HID boot keyboard and one HID boot mouse.
/// Each one gets its own context page, interrupt ring and report page.
const MAX_DEVICES: usize = 2;
/// Index that means "this driver has no device of that kind".
const NO_DEVICE: u8 = 0xFF;

const RESET_TIMEOUT_US: u64 = 100_000;
const RUN_TIMEOUT_US: u64 = 100_000;
const PORT_TIMEOUT_US: u64 = 150_000;
const CMD_TIMEOUT_US: u64 = 200_000;
const TRANSFER_TIMEOUT_US: u64 = 200_000;

// ------------------------------- memory ----------------------------------

#[repr(align(4096))]
struct Page([u8; 4096]);

static mut CMD_RING: Page = Page([0; 4096]);
static mut EVT_RING: Page = Page([0; 4096]);
static mut ERST: Page = Page([0; 4096]);
static mut DCBAA: Page = Page([0; 4096]);
static mut INPUT_CTX: Page = Page([0; 4096]);
static mut DEV_CTX: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut EP0_RING: Page = Page([0; 4096]);
static mut EPIN_RING: [Page; MAX_DEVICES] = [const { Page([0; 4096]) }; MAX_DEVICES];
static mut DATA: Page = Page([0; 4096]);
/// Copy of the last descriptor DMA write read with volatile loads. The device
/// updates `DATA` behind the compiler's back, so descriptor parsing must not
/// reuse a cached non-volatile load from an earlier device or request.
static mut DESCRIPTORS: [u8; 512] = [0; 512];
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

/// Name of a command TRB type for the timeout diagnostic line.
fn command_name(kind: u32) -> &'static str {
    match kind {
        TRB_ENABLE_SLOT => "Enable Slot",
        TRB_ADDRESS_DEVICE => "Address Device",
        TRB_CONFIGURE_ENDPOINT => "Configure Endpoint",
        TRB_RESET_DEVICE => "Reset Device",
        _ => "unknown command",
    }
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

/// Disable the controller after a bounded wait expired or the register window
/// could not be mapped. Stop the run state with a bounded wait, then mark USB
/// unavailable so the machine keeps booting to the login prompt and the shell.
fn disable(ctl: &mut Controller, state: &'static str, error: &'static str) -> Info {
    ctl.ready = false;
    ctl.enumerated = true;
    ctl.halt();
    unsafe {
        INFO.running = false;
    }
    set_state(state);
    fail(error);
    kprintln!("[ xhci ] disabled   controller off; USB is unavailable and the boot continues");
    info()
}

// ------------------------------ controller --------------------------------

struct Controller {
    base: u64,
    op: u64,
    rt: u64,
    db: u64,
    max_slots: u8,
    ports: u8,
    cmd: Ring,
    ep0: Ring,
    /// One interrupt IN ring per attached device.
    epin: [Ring; MAX_DEVICES],
    events: Consumer,
    decoder: Decoder,
    mouse: MouseQueue,
    /// Slot id of the device being enumerated. Control transfers use it.
    slot: u8,
    /// Slot id and endpoint index of every armed device, by device index.
    slots: [u8; MAX_DEVICES],
    dcis: [u8; MAX_DEVICES],
    device_ports: [u8; MAX_DEVICES],
    armed: [bool; MAX_DEVICES],
    report_index: [u8; MAX_DEVICES],
    armed_report: [u8; MAX_DEVICES],
    /// Device index of the keyboard and of the mouse, `NO_DEVICE` when absent.
    keyboard: u8,
    mouse_device: u8,
    ready: bool,
    /// True once the root-port scan has run (or the controller was disabled).
    enumerated: bool,
    live: bool,
    mouse_live: bool,
    command_code: u32,
    command_slot: u8,
    /// Last event TRB this driver consumed, for command timeout diagnostics.
    last_event: Trb,
    last_event_index: u16,
    last_event_valid: bool,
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
            ep0: Ring::new(EP0_TRBS),
            epin: [Ring::new(EPIN_TRBS); MAX_DEVICES],
            events: Consumer::new(EVT_TRBS),
            decoder: Decoder::new(),
            mouse: MouseQueue::new(),
            slot: 0,
            slots: [0; MAX_DEVICES],
            dcis: [0; MAX_DEVICES],
            device_ports: [0; MAX_DEVICES],
            armed: [false; MAX_DEVICES],
            report_index: [0; MAX_DEVICES],
            armed_report: [0; MAX_DEVICES],
            keyboard: NO_DEVICE,
            mouse_device: NO_DEVICE,
            ready: false,
            enumerated: false,
            live: false,
            mouse_live: false,
            command_code: 0,
            command_slot: 0,
            last_event: Trb::empty(),
            last_event_index: 0,
            last_event_valid: false,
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
        let ready = wait_until(
            deadline,
            || (self.read32(base, offset) & mask != 0) == set,
            tsc,
        );
        if ready {
            Some(elapsed_us(start))
        } else {
            None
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
        if !event_trb_ready(trb.control, cycle) {
            return None;
        }
        self.events.advance();
        let (next, _) = self.events.slot();
        self.last_event = trb;
        self.last_event_index = index;
        self.last_event_valid = true;
        self.update_erdp(next);
        Some(trb)
    }

    /// Push one TRB on the command ring (`which` 0) or the endpoint 0 ring
    /// (`which` 1).
    fn queue(&mut self, which: u8, trb: Trb) {
        match which {
            0 => push_trb(
                page_address(ptr::addr_of_mut!(CMD_RING)),
                &mut self.cmd,
                trb,
            ),
            _ => push_trb(
                page_address(ptr::addr_of_mut!(EP0_RING)),
                &mut self.ep0,
                trb,
            ),
        }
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

    /// Which attached device owns endpoint `dci` in slot `slot`. A transfer
    /// event names both, and two devices may use the same endpoint number, so
    /// both have to match.
    fn device_for_transfer(&self, slot: u8, dci: u8) -> Option<usize> {
        let mut device = 0usize;
        while device < MAX_DEVICES {
            if self.slots[device] == slot && self.dcis[device] == dci {
                return Some(device);
            }
            device += 1;
        }
        None
    }

    fn command(&mut self, trb: Trb) -> Result<(u32, u8), &'static str> {
        let command_ring = page_address(ptr::addr_of_mut!(CMD_RING));
        let (trb_index, _) = self.cmd.slot();
        let trb_address = command_ring + trb_index as u64 * 16;
        let kind = trb_type(&trb);
        self.queue(0, trb);
        // Doorbell 0 targets the host controller command ring.
        self.doorbell(0, 0);
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, CMD_TIMEOUT_US);
        loop {
            while let Some(event) = self.poll_event() {
                if let Some((code, slot)) = command_completion(event.status, event.control) {
                    return Ok((code, slot));
                }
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
                kprintln!(
                    "[ xhci ] cmd timeout {} (type {}) | ring {:#x} | TRB {:#x} | doorbell0 0x0 | db {:#x} | CRCR {:#x}",
                    command_name(kind),
                    kind,
                    command_ring,
                    trb_address,
                    self.db,
                    self.read64(self.op, CRCR)
                );
                if self.last_event_valid {
                    kprintln!(
                        "[ xhci ] last event  index {} | param {:#x} | status {:#x} | control {:#x} | type {} | code {}",
                        self.last_event_index,
                        self.last_event.param,
                        self.last_event.status,
                        self.last_event.control,
                        trb_type(&self.last_event),
                        self.last_event.status >> 24
                    );
                } else {
                    kprintln!("[ xhci ] last event  none consumed since reset");
                }
                return Err("no Command Completion event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// Stop the controller and wait a bounded time for USBSTS.HCH. A timeout
    /// leaves the boot alive; `disable` still marks the driver unavailable.
    fn halt(&mut self) {
        if self.op == 0 || self.status() & USBSTS_HCH != 0 {
            return;
        }
        let command = self.usbcmd();
        self.write32(self.op, USBCMD, command & !USBCMD_RS);
        match self.wait_bits(self.op, USBSTS, USBSTS_HCH, true, RESET_TIMEOUT_US) {
            Some(elapsed) => kprintln!(
                "[ xhci ] halt        USBCMD.RS=0 | HCH=1 after {} us | USBSTS {:#x}",
                elapsed,
                self.status()
            ),
            None => kprintln!(
                "[ xhci ] halt        USBCMD.RS=0 but USBSTS.HCH stayed 0 | USBSTS {:#x}",
                self.status()
            ),
        }
    }

    fn wait_transfer(&mut self, dci: u8, micros: u64) -> Result<u32, &'static str> {
        let start = tsc();
        let deadline = Deadline::after(start, cpu::info().tsc_hz, micros);
        loop {
            while let Some(event) = self.poll_event() {
                match trb_type(&event) {
                    EVT_TRANSFER => {
                        // A Transfer Event names its slot id in bits 31:24 and
                        // its endpoint id in bits 20:16 of the control dword.
                        if trb_event_endpoint(&event) != dci
                            || trb_event_slot(&event) != self.slot
                        {
                            continue;
                        }
                        let code = event.status >> 24;
                        if code == CC_SUCCESS || code == CC_SHORT_PACKET {
                            return Ok(event.status & 0x00FF_FFFF);
                        }
                        return Err("transfer completed with an error");
                    }
                    EVT_COMMAND => {
                        self.command_code = event.status >> 24;
                        self.command_slot = (event.control >> 24) as u8;
                        continue;
                    }
                    EVT_PORT_STATUS => continue,
                    _ => continue,
                }
            }
            if deadline.reached(tsc()) {
                return Err("no Transfer Event arrived in time");
            }
            core::hint::spin_loop();
        }
    }

    /// One control transfer on endpoint 0. `data` is a physical address in the
    /// driver's own BSS page; `length` is the number of bytes to move.
    fn control(
        &mut self,
        setup: [u8; 8],
        data: u64,
        length: usize,
        dir_in: bool,
    ) -> Result<u32, &'static str> {
        if self.slot == 0 {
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
        self.queue(1, setup_trb);

        if length > 0 {
            let data_trb = Trb {
                param: data,
                status: length as u32,
                control: TRB_IOC | ((dir_in as u32) << 16) | (TRB_DATA << TRB_TYPE_SHIFT),
            };
            self.queue(1, data_trb);
        }

        // The status stage runs in the opposite direction of the data stage.
        let status_in = length == 0 || !dir_in;
        let status_trb = Trb {
            param: 0,
            status: 0,
            control: TRB_IOC | ((status_in as u32) << 16) | (TRB_STATUS << TRB_TYPE_SHIFT),
        };
        self.queue(1, status_trb);
        self.doorbell(self.slot, EP0_DCI);

        let residual = self.wait_transfer(EP0_DCI, TRANSFER_TIMEOUT_US)?;
        Ok(length.saturating_sub(residual as usize) as u32)
    }

    fn get_descriptor(&mut self, kind: u8, length: usize) -> Result<usize, &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x80; // device to host, standard, device
        setup[1] = 0x06; // GET_DESCRIPTOR
        setup[2] = 0x00; // descriptor index 0
        setup[3] = kind;
        setup[6] = (length & 0xFF) as u8;
        setup[7] = (length >> 8) as u8;
        let moved = self.control(setup, page_address(ptr::addr_of_mut!(DATA)), length, true)?;
        Ok(moved as usize)
    }

    fn request(
        &mut self,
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
        self.control(setup, 0, length, false)?;
        Ok(())
    }

    fn class_request(&mut self, request: u8, value: u16, index: u16) -> Result<(), &'static str> {
        let mut setup = [0u8; 8];
        setup[0] = 0x21; // host to device, class, interface
        setup[1] = request;
        setup[2] = (value & 0xFF) as u8;
        setup[3] = (value >> 8) as u8;
        setup[4] = (index & 0xFF) as u8;
        setup[5] = (index >> 8) as u8;
        self.control(setup, 0, 0, false)?;
        Ok(())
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
    unsafe { (*page).0.fill(0) };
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
    let length = length.min(512);
    let source = ptr::addr_of!(DATA) as *const u8;
    let copy = ptr::addr_of_mut!(DESCRIPTORS) as *mut u8;
    // SAFETY: the control transfer wrote `length` bytes into the DATA page and
    // the copy buffer holds 512 bytes, the largest configuration descriptor
    // this driver accepts. Volatile loads cover DMA writes to `DATA`.
    unsafe {
        let mut index = 0usize;
        while index < length {
            ptr::write_volatile(copy.add(index), ptr::read_volatile(source.add(index)));
            index += 1;
        }
        core::slice::from_raw_parts(copy, length)
    }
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
        zero_page(device_slot(ptr::addr_of_mut!(EPIN_RING), device));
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
    ctl.ep0 = Ring::new(EP0_TRBS);
    ctl.epin = [Ring::new(EPIN_TRBS); MAX_DEVICES];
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

    // Command Ring Control Register: the command ring base address in bits
    // 63:4 (bits 3:0 are reserved) and RCS=1, the initial producer cycle state.
    // HCRST resets CRCR to zero; without this write every command stays unseen.
    ctl.write64(
        ctl.op,
        CRCR,
        command_ring_crcr(page_address(ptr::addr_of_mut!(CMD_RING))),
    );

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
    ctl.write32(ctl.rt, IMAN, 0);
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
        control: command_trb_control(TRB_ENABLE_SLOT, 0),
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
    let ep0_ring = page_address(ptr::addr_of_mut!(EP0_RING));
    let device_ctx = device_page(ptr::addr_of_mut!(DEV_CTX), device);
    // The output device context for this slot must be blank, and the array must
    // point at it; otherwise the controller has nowhere to put the slot state.
    zero_page(device_slot(ptr::addr_of_mut!(DEV_CTX), device));
    // SAFETY: `slot` is the id Enable Slot returned, so it is below MaxSlots and
    // inside the DCBAA page.
    unsafe {
        ptr::write_volatile(
            (page_address(ptr::addr_of_mut!(DCBAA)) + slot as u64 * 8) as *mut u64,
            device_ctx,
        )
    };
    // Each device starts its control ring at slot zero with cycle 1. The page
    // is shared by the enumerations, so old TRBs from the previous device must
    // be cleared: otherwise the controller keeps following those TRBs after the
    // new device's control transfer and overwrites its descriptor buffer.
    zero_page(ptr::addr_of_mut!(EP0_RING));
    ctl.ep0 = Ring::new(EP0_TRBS);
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
        control: command_trb_control(TRB_ADDRESS_DEVICE, slot),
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
        control: command_trb_control(TRB_RESET_DEVICE, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Reset Device failed on a USB 2 port");
    }
    Ok(())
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
        control: command_trb_control(TRB_CONFIGURE_ENDPOINT, slot),
    })?;
    if code != CC_SUCCESS {
        return Err("Configure Endpoint failed");
    }
    Ok(dci)
}

fn arm_endpoint(ctl: &mut Controller, device: usize) {
    let index = device.min(MAX_DEVICES - 1);
    if !ctl.ready || ctl.slots[index] == 0 {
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
    let target = ctl.dcis[index];
    let slot = ctl.slots[index];
    ctl.doorbell(slot, target);
}

// --------------------------------- init -----------------------------------

/// Bring up the first xHCI controller and one HID boot keyboard. Every outcome,
/// including "no controller", is printed here so `main.rs` only makes the call.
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
        return disable(ctl, "no register window", "xHCI BAR0 is not a memory BAR");
    }
    enable_bus_master(&device);
    // The capability block is the first page; the rest is mapped after the
    // controller has told us how large it is.
    if !paging::map_mmio(bar, CONFIG_BYTES as usize) {
        return disable(
            ctl,
            "not mapped",
            "xHCI register window could not be mapped uncached",
        );
    }

    let base = bar;
    let caplength = (ctl.read32(base, CAPLENGTH) & 0xFF) as u64;
    let hcsparams1 = ctl.read32(base, HCSPARAMS1);
    let max_slots = (hcsparams1 & 0xFF) as u8;
    let max_intrs = ((hcsparams1 >> 8) & 0xFF) as u8;
    // xHCI HCSPARAMS1: MaxSlots [7:0], MaxIntrs [15:8], MaxPorts [31:24].
    let ports = ((hcsparams1 >> 24) & 0xFF) as u8;
    let hcsparams2 = ctl.read32(base, HCSPARAMS2);
    let scratchpad = (hcsparams2 >> 16) & 0x1F | (((hcsparams2 >> 21) & 0x1F) << 5);
    let dboff_raw = ctl.read32(base, DBOFF);
    let rtsoff_raw = ctl.read32(base, RTSOFF);
    let dboff = dboff_raw as u64;
    let rtsoff = rtsoff_raw as u64;
    let version = ctl.read32(base, HCIVERSION) as u16;
    let op = base + caplength;
    let rt = base + rtsoff;
    let db = base + dboff;

    // `rtsoff` and `dboff` are offsets from BAR0, not addresses. Adding `base`
    // first and then using the result as a byte count made a 64-bit BAR ask
    // map_mmio to walk hundreds of GiB of page tables. Keep the calculation in
    // BAR-relative bytes and reject an offset block outside the bounded window.
    let needed = match register_window_bytes(caplength as u8, rtsoff_raw, dboff_raw, max_slots, ports) {
        Some(needed) => needed,
        None => {
            return disable(
                ctl,
                "bad register window",
                "xHCI capability block reports offsets outside the bounded MMIO window",
            )
        }
    };
    if needed > CONFIG_BYTES
        && !paging::map_mmio(base + CONFIG_BYTES, (needed - CONFIG_BYTES) as usize)
    {
        return disable(
            ctl,
            "not mapped",
            "xHCI register window above the first page could not be mapped",
        );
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
        bar,
        version,
        max_slots,
        ports,
        max_intrs,
        scratchpad
    );

    let status = match reset_controller(ctl) {
        Ok(status) => status,
        Err(error) => return disable(ctl, "reset failed", error),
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
        return disable(ctl, "structures failed", error);
    }
    kprintln!(
        "[ xhci ] memory      command ring {:#x} | event ring {:#x} | ERST {:#x} | DCBAA {:#x} | CRCR {:#x}",
        page_address(ptr::addr_of_mut!(CMD_RING)),
        page_address(ptr::addr_of_mut!(EVT_RING)),
        page_address(ptr::addr_of_mut!(ERST)),
        page_address(ptr::addr_of_mut!(DCBAA)),
        ctl.read64(ctl.op, CRCR)
    );

    let elapsed = match start_controller(ctl) {
        Ok(elapsed) => elapsed,
        Err(error) => return disable(ctl, "not running", error),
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

    set_state("running, enumerate deferred");
    // Root-port enumeration is deliberately off the boot path: a controller
    // that answers reset but stalls on a port can only delay the first input
    // poll after boot, never the boot log, the login prompt or the scheduler.
    // Every wait inside the scan has a deadline; a timeout disables the
    // controller and returns, so the shell still starts.
    kprintln!("[ xhci ] deferred    root-port enumeration runs on the first input poll");
    info()
}

/// Walk the root ports once, after boot, and arm at most one keyboard and one
/// mouse. A timeout disables the controller and returns; boot continues.
fn scan_ports(ctl: &mut Controller) -> Info {
    let mut port = 1u16;
    let mut connected = 0u8;
    let mut devices = 0usize;
    let mut keyboard: Option<usize> = None;
    let mut mouse: Option<usize> = None;
    while port <= ctl.ports as u16 {
        let port_u8 = port as u8;
        let status = ctl.read32(ctl.op, ctl.port_offset(port_u8));
        if status & PORTSC_CCS != 0 {
            connected += 1;
            kprintln!(
                "[ xhci ] port {}      connected | speed {} | PLS {} | power {}",
                port,
                (status & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT,
                (status & PORTSC_PLS_MASK) >> 5,
                if status & PORTSC_PP != 0 { "on" } else { "off" }
            );
            if devices >= MAX_DEVICES {
                kprintln!(
                    "[ xhci ] port {}      ignored: this driver keeps one keyboard and one mouse",
                    port
                );
                port += 1;
                continue;
            }
            match attach_port(ctl, port_u8, devices) {
                Ok(Some(attachment)) => {
                    let index = devices;
                    ctl.slots[index] = attachment.slot;
                    ctl.dcis[index] = attachment.dci;
                    ctl.device_ports[index] = port_u8;
                    match attachment.role {
                        Role::Keyboard => {
                            keyboard = Some(index);
                            unsafe {
                                INFO.keyboard = true;
                                INFO.keyboard_port = port_u8;
                                INFO.address = attachment.address;
                                INFO.endpoint = attachment.endpoint;
                                INFO.endpoint_mps = attachment.max_packet;
                                INFO.interval = attachment.interval;
                            }
                            kprintln!(
                                "[ xhci ] keyboard    slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
                                attachment.slot,
                                attachment.address,
                                attachment.vendor,
                                attachment.product,
                                attachment.endpoint,
                                attachment.max_packet,
                                attachment.interval
                            );
                        }
                        Role::Mouse => {
                            mouse = Some(index);
                            unsafe {
                                INFO.mouse = true;
                                INFO.mouse_port = port_u8;
                                INFO.mouse_address = attachment.address;
                                INFO.mouse_endpoint = attachment.endpoint;
                                INFO.mouse_endpoint_mps = attachment.max_packet;
                                INFO.mouse_interval = attachment.interval;
                                INFO.mouse_vendor = attachment.vendor;
                                INFO.mouse_product = attachment.product;
                            }
                            kprintln!(
                                "[ xhci ] mouse       slot {} | address {} | {:04x}:{:04x} | endpoint 0x{:02x} | MPS {} B | interval {}",
                                attachment.slot,
                                attachment.address,
                                attachment.vendor,
                                attachment.product,
                                attachment.endpoint,
                                attachment.max_packet,
                                attachment.interval
                            );
                        }
                    }
                    devices += 1;
                    arm_endpoint(ctl, index);
                }
                Ok(None) => {
                    kprintln!(
                        "[ xhci ] port {}      no HID boot keyboard or boot mouse on this port",
                        port
                    );
                }
                Err(error) => {
                    return disable(ctl, "disabled", error);
                }
            }
        }
        port += 1;
    }

    ctl.keyboard = match keyboard {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };
    ctl.mouse_device = match mouse {
        Some(index) => index as u8,
        None => NO_DEVICE,
    };

    if connected == 0 {
        set_state("running, no device");
        kprintln!("[ xhci ] ports       no device attached to any root port");
    } else if keyboard.is_none() && mouse.is_none() {
        set_state("running, no HID device");
        kprintln!("[ xhci ] hid         no HID boot keyboard or boot mouse found on any root port");
    } else if keyboard.is_none() {
        set_state("running, no keyboard");
        kprintln!("[ xhci ] hid         no HID boot keyboard found; serial and PS/2 stay in charge");
    } else if mouse.is_none() {
        set_state("keyboard armed, no mouse");
        kprintln!("[ xhci ] hid         no HID boot mouse found; the keyboard keeps working");
    } else {
        set_state("keyboard and mouse armed");
    }
    info()
}

/// Run the deferred root-port scan on the first input poll after boot. The
/// boot path only resets and starts the controller; nothing here can hold the
/// login prompt or the scheduler, and a controller that fails during the scan
/// is disabled by `disable`.
fn ensure_enumerated(ctl: &mut Controller) {
    if !ctl.ready || ctl.enumerated {
        return;
    }
    ctl.enumerated = true;
    scan_ports(ctl);
}

/// What one attached root port turned out to be. The caller stores it under the
/// device index that the context page, ring and report page were taken from.
struct Attachment {
    role: Role,
    slot: u8,
    dci: u8,
    address: u8,
    vendor: u16,
    product: u16,
    endpoint: u8,
    max_packet: u16,
    interval: u8,
}

fn attach_port(
    ctl: &mut Controller,
    port: u8,
    device: usize,
) -> Result<Option<Attachment>, &'static str> {
    let (_status, speed) = port_reset(ctl, port)?;
    unsafe {
        INFO.speed = speed;
    }
    kprintln!(
        "[ xhci ] port {}      reset complete | speed {} | PED=1",
        port,
        speed
    );

    let slot = enable_slot(ctl)?;
    ctl.slot = slot;
    let mut address = address_device(ctl, device, slot, speed, port)?;
    kprintln!(
        "[ xhci ] slot {}      enabled | device address {}",
        slot,
        address
    );

    // A USB 2 device needs the device-level reset after it has been addressed;
    // the port itself was reset before Address Device. Reset Device returns the
    // slot to Default, so the slot must be addressed again before Configure
    // Endpoint accepts it.
    if (1..=3).contains(&speed) {
        reset_device(ctl, slot)?;
        address = address_device(ctl, device, slot, speed, port)?;
        kprintln!(
            "[ xhci ] reset       slot {} reset | addressed again as {}",
            slot,
            address
        );
    }

    let length = ctl.get_descriptor(1, 18)?;
    if length < 18 {
        return Err("device descriptor came back short");
    }
    let descriptor = descriptor_bytes(length);
    let vendor = u16::from_le_bytes([descriptor[8], descriptor[9]]);
    let product = u16::from_le_bytes([descriptor[10], descriptor[11]]);
    unsafe {
        INFO.vendor = vendor;
        INFO.product = product;
    }
    kprintln!(
        "[ xhci ] device      {:04x}:{:04x} | USB {}.{} | EP0 max packet {} | {} configuration(s)",
        vendor,
        product,
        descriptor[3] >> 4,
        descriptor[3] & 0x0F,
        descriptor[7],
        descriptor[17]
    );

    let header = ctl.get_descriptor(2, 9)?;
    if header < 9 {
        return Err("configuration descriptor header came back short");
    }
    let total =
        u16::from_le_bytes([descriptor_bytes(header)[2], descriptor_bytes(header)[3]]) as usize;
    if total < 9 || total > 512 {
        return Err("configuration descriptor reports an impossible length");
    }
    let read = ctl.get_descriptor(2, total)?;
    // A device this driver does not speak to (mass storage, hub, a report
    // protocol HID interface) is one log line in the caller and never armed.
    let Some((interface, role)) = scan_configuration(descriptor_bytes(read)) else {
        return Ok(None);
    };
    if interface.config_value == 0 {
        return Err("configuration descriptor has no usable configuration value");
    }

    ctl.request(0x09, interface.config_value as u16, 0, 0)?;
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

    // Boot protocol, then an indefinite idle period: the device reports only
    // when its state changes, which is what the polled path expects. The mouse
    // sends one three-byte report per change, the keyboard eight.
    ctl.class_request(0x0B, 0, interface.interface as u16)?;
    ctl.class_request(0x0A, 0, interface.interface as u16)?;

    let dci = configure_endpoint(ctl, device, slot, speed, port, address, &interface)?;
    kprintln!(
        "[ xhci ] endpoint    0x{:02x} IN | DCI {} | max packet {} | interval {} | ring {:#x}",
        interface.endpoint,
        dci,
        interface.max_packet,
        interface.interval,
        device_page(ptr::addr_of_mut!(EPIN_RING), device)
    );
    Ok(Some(Attachment {
        role,
        slot,
        dci,
        address,
        vendor,
        product,
        endpoint: interface.endpoint,
        max_packet: interface.max_packet,
        interval: interface.interval,
    }))
}

// ------------------------------- polling ----------------------------------

fn drain(ctl: &mut Controller) {
    while let Some(event) = ctl.poll_event() {
        match trb_type(&event) {
            EVT_TRANSFER => {
                let Some(device) =
                    ctl.device_for_transfer(trb_event_slot(&event), trb_event_endpoint(&event))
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
                    if !ctl.mouse_live {
                        kprintln!(
                            "[ xhci ] mouse       report received | dx {} dy {} buttons {:#x}",
                            mouse.dx, mouse.dy, mouse.buttons
                        );
                    }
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
                // A disconnect after boot ends that device only; the other one
                // keeps its endpoint, and a keyboard falls back to PS/2 and
                // serial on the next read.
                let port = (event.param >> 24) as u8;
                let offset = ctl.port_offset(port.max(1));
                let status = ctl.read32(ctl.op, offset);
                ctl.write32(
                    ctl.op,
                    offset,
                    (status & PORTSC_PRESERVE) | (status & PORTSC_CHANGES),
                );
                if status & PORTSC_CCS == 0 {
                    let mut lost = false;
                    let mut device = 0usize;
                    while device < MAX_DEVICES {
                        if ctl.device_ports[device] == port && ctl.slots[device] != 0 {
                            ctl.armed[device] = false;
                            ctl.slots[device] = 0;
                            lost = true;
                        }
                        device += 1;
                    }
                    if lost {
                        fail("a HID device disconnected; its endpoint is no longer armed");
                    }
                }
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
    ensure_enumerated(ctl);
    if !ctl.ready {
        return None;
    }
    let mut byte = ctl.decoder.pop();
    if byte.is_none() {
        drain(ctl);
        byte = ctl.decoder.pop();
    }
    if let Some(byte) = byte {
        if !ctl.live {
            kprintln!("[ xhci ] keyboard    key press received | USB HID boot keyboard is live");
        }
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
    if !ctl.ready {
        return None;
    }
    ensure_enumerated(ctl);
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
    unsafe { CONTROLLER.ready && INFO.keyboard }
}

/// True once the USB mouse has produced at least one report.
pub fn mouse_live() -> bool {
    unsafe { CONTROLLER.mouse_live }
}

/// True when a HID boot mouse is addressed and its endpoint is armed.
pub fn mouse_armed() -> bool {
    unsafe { CONTROLLER.ready && INFO.mouse && CONTROLLER.mouse_device != NO_DEVICE }
}

const CONFIG_BYTES: u64 = 4096;
