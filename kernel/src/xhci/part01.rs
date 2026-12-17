use core::ptr;

// The storage pieces live in their own files and are declared here so the
// driver owns them: the wire format, the block layer, the endpoint table, the
// block sink and the read-only mount.
#[path = "../usb_msc.rs"]
pub mod usb_msc;
#[path = "../usb_block.rs"]
mod usb_block;
#[path = "../usb_endpoints.rs"]
mod usb_endpoints;
#[path = "../usb_class.rs"]
mod usb_class;
#[path = "../usb_hotplug.rs"]
mod usb_hotplug;
#[path = "../usb_storage.rs"]
pub mod usb_storage;
#[path = "../usb_mount.rs"]
pub mod usb_mount;

use crate::cpu;
use crate::paging;
use crate::pci;
use self::usb_block::Geometry;
use self::usb_class::{classify, DeviceClass, HidInterface, MscInterface, Role};
use crate::hid_report::{self, Decoded, Kind as ReportKind, ReportLayout, TouchFrame, TouchGeometry};
use self::usb_endpoints::{Kind, Table, MAX_DEVICES, NO_DEVICE};
use self::usb_hotplug::{
    arm_after_connect, event_port, plan_connect, plan_disconnect, port_action, slot_target,
    transfer_target, ConnectPlan, PortAction,
};
use self::usb_msc::{Exchange, Link};
use crate::xhci_core::{
    command_completion, command_ring_crcr, command_trb_control, decode_mouse_report,
    event_trb_ready, register_window_bytes, wait_until, AbsPointer, AbsQueue, Consumer, Deadline,
    Decoder, MouseEvent, MouseQueue, Ring, PORT_BASE, PORT_STRIDE, REPORT_BYTES,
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
const TRB_DISABLE_SLOT: u32 = 10;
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
/// Stride of one report buffer inside the per-device report page. Boot
/// reports use 8 bytes; a report-protocol pointer or touch report can use up
/// to this many bytes.
const REPORT_STRIDE: usize = 64;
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

/// One row of the `usbdev` command: port, slot, class and state.
#[derive(Clone, Copy)]
pub struct DeviceInfo {
    pub used: bool,
    pub device: u8,
    pub port: u8,
    pub slot: u8,
    pub class: &'static str,
    pub state: &'static str,
}

impl DeviceInfo {
    const ABSENT: DeviceInfo = DeviceInfo {
        used: false,
        device: NO_DEVICE,
        port: 0,
        slot: 0,
        class: "none",
        state: "absent",
    };
}

/// Every device entry the controller holds, including entries whose device was
/// removed. A removed entry keeps its port and class with state `gone`.
pub fn devices() -> [DeviceInfo; MAX_DEVICES] {
    // SAFETY: the table is written on the polling path and copied out here.
    let ctl = unsafe { &*ptr::addr_of!(CONTROLLER) };
    let mut out = [DeviceInfo::ABSENT; MAX_DEVICES];
    let mut index = 0usize;
    while index < MAX_DEVICES {
        if let Some(entry) = ctl.devices.get(index) {
            let state = if !entry.attached {
                "gone"
            } else if entry.kind == Kind::Storage {
                let record = storage_of(index);
                if record.present && !record.ready {
                    record.state
                } else {
                    "ready"
                }
            } else if entry.slot == 0 {
                "pending"
            } else {
                "ready"
            };
            out[index] = DeviceInfo {
                used: true,
                device: index as u8,
                port: entry.port,
                slot: entry.slot,
                class: entry.kind.name(),
                state,
            };
        }
        index += 1;
    }
    out
}

fn set_state(state: &'static str) {
    // SAFETY: single-threaded polling path.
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

