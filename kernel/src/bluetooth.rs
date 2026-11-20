//! ANGEL BT — HCI transport over a 16550 UART (H4).
//!
//! Scope: controller bring-up over a second UART. The transport is real H4
//! framing; the test controller is supplied by the host harness because QEMU
//! has no emulated Bluetooth radio. This module does not claim over-the-air
//! Bluetooth, pairing, L2CAP, SDP or GATT.

use crate::{cpu, interrupts, serial};

const COM2: u16 = 0x2F8;

const HCI_RESET: u16 = 0x0C03;
const HCI_READ_LOCAL_VERSION: u16 = 0x1001;
const HCI_READ_BD_ADDR: u16 = 0x1009;
const HCI_READ_BUFFER_SIZE: u16 = 0x1005;
const HCI_SET_EVENT_MASK: u16 = 0x0C01;

const EVENT_COMMAND_COMPLETE: u8 = 0x0E;
const EVENT_COMMAND_STATUS: u8 = 0x0F;

#[derive(Clone, Copy)]
pub struct Report {
    pub initialized: bool,
    pub hci_version: u8,
    pub hci_revision: u16,
    pub lmp_version: u8,
    pub manufacturer: u16,
    pub bd_addr: [u8; 6],
    pub acl_mtu: u16,
    pub sco_mtu: u8,
    pub acl_packets: u16,
    pub sco_packets: u16,
    pub commands: u32,
    pub events: u32,
    pub error: &'static str,
}

impl Report {
    const EMPTY: Report = Report {
        initialized: false,
        hci_version: 0,
        hci_revision: 0,
        lmp_version: 0,
        manufacturer: 0,
        bd_addr: [0; 6],
        acl_mtu: 0,
        sco_mtu: 0,
        acl_packets: 0,
        sco_packets: 0,
        commands: 0,
        events: 0,
        error: "not initialised",
    };
}

static mut REPORT: Report = Report::EMPTY;

pub fn info() -> Report {
    unsafe { REPORT }
}

fn uart_init() {
    // SAFETY: COM2 is the standard second 16550 port; CPL0 I/O.
    unsafe {
        serial::outb(COM2 + 1, 0x00);
        serial::outb(COM2 + 3, 0x80);
        serial::outb(COM2 + 0, 0x01); // 115200 baud
        serial::outb(COM2 + 1, 0x00);
        serial::outb(COM2 + 3, 0x03); // 8N1
        serial::outb(COM2 + 2, 0xC7); // FIFO enable/clear
        serial::outb(COM2 + 4, 0x03); // DTR/RTS
    }
}

fn uart_read() -> Option<u8> {
    // SAFETY: read-only status/data port of COM2.
    unsafe {
        if serial::inb(COM2 + 5) & 0x01 != 0 {
            Some(serial::inb(COM2))
        } else {
            None
        }
    }
}

fn uart_write_byte(byte: u8) -> bool {
    // SAFETY: bounded polling of the COM2 transmitter, then one data write.
    unsafe {
        for _ in 0..100_000 {
            if serial::inb(COM2 + 5) & 0x20 != 0 {
                serial::outb(COM2, byte);
                return true;
            }
            core::hint::spin_loop();
        }
    }
    false
}

fn write_all(bytes: &[u8]) -> bool {
    bytes.iter().all(|byte| uart_write_byte(*byte))
}

fn deadline(milliseconds: u64) -> u64 {
    let hz = cpu::info().tsc_hz.max(1);
    unsafe { core::arch::x86_64::_rdtsc() }.saturating_add(hz.saturating_mul(milliseconds) / 1000)
}

fn read_timeout(limit: u64) -> Option<u8> {
    loop {
        if let Some(byte) = uart_read() {
            return Some(byte);
        }
        if unsafe { core::arch::x86_64::_rdtsc() } >= limit {
            return None;
        }
        interrupts::idle();
    }
}

fn send_command(opcode: u16, params: &[u8]) -> bool {
    if params.len() > 255 {
        return false;
    }
    let header = [0x01, (opcode & 0xFF) as u8, (opcode >> 8) as u8, params.len() as u8];
    if !write_all(&header) {
        return false;
    }
    if !write_all(params) {
        return false;
    }
    unsafe {
        REPORT.commands = REPORT.commands.saturating_add(1);
    }
    true
}

/// Read one H4 event and return `(event_code, parameter_length)`.
fn read_event(params: &mut [u8; 255]) -> Option<(u8, usize)> {
    let packet_type = read_timeout(deadline(1000))?;
    if packet_type != 0x04 {
        unsafe { REPORT.error = "unexpected H4 packet type" };
        return None;
    }
    let code = read_timeout(deadline(1000))?;
    let length = read_timeout(deadline(1000))? as usize;
    if length > params.len() {
        unsafe { REPORT.error = "HCI event too large" };
        return None;
    }
    for slot in params.iter_mut().take(length) {
        *slot = read_timeout(deadline(1000))?;
    }
    unsafe {
        REPORT.events = REPORT.events.saturating_add(1);
    }
    Some((code, length))
}

/// Send a command and wait for its Command Complete. The returned payload is
/// the complete-event return parameter block, including the status byte.
fn command(opcode: u16, params: &[u8], result: &mut [u8; 255]) -> Option<usize> {
    if !send_command(opcode, params) {
        unsafe { REPORT.error = "HCI UART write failed" };
        return None;
    }
    let limit = deadline(1500);
    let mut event = [0u8; 255];
    while unsafe { core::arch::x86_64::_rdtsc() } < limit {
        let Some((code, length)) = read_event(&mut event) else {
            continue;
        };
        if code == EVENT_COMMAND_STATUS {
            // Command Status is not a completion. A failed status is reported
            // through the Command Complete that follows for these commands.
            continue;
        }
        if code != EVENT_COMMAND_COMPLETE || length < 4 {
            continue;
        }
        let returned_opcode = u16::from_le_bytes([event[1], event[2]]);
        if returned_opcode != opcode {
            continue;
        }
        let payload_length = length - 3;
        result[..payload_length].copy_from_slice(&event[3..length]);
        return Some(payload_length);
    }
    unsafe { REPORT.error = "HCI command timed out" };
    None
}

fn fail(error: &'static str) -> bool {
    unsafe {
        REPORT.error = error;
        REPORT.initialized = false;
    }
    false
}

/// Bring up the controller and issue the small, synchronous command set used
/// by the shell. Returns false on any malformed or timed-out response.
pub fn init() -> bool {
    unsafe {
        REPORT = Report::EMPTY;
    }
    uart_init();
    let mut result = [0u8; 255];

    let Some(length) = command(HCI_RESET, &[], &mut result) else {
        return fail("reset: no Command Complete");
    };
    if length < 1 || result[0] != 0 {
        return fail("reset: controller rejected");
    }

    let Some(length) = command(HCI_READ_LOCAL_VERSION, &[], &mut result) else {
        return fail("read local version: no Command Complete");
    };
    if length < 9 || result[0] != 0 {
        return fail("read local version: bad response");
    }
    let hci_version = result[1];
    let hci_revision = u16::from_le_bytes([result[2], result[3]]);
    let lmp_version = result[4];
    let manufacturer = u16::from_le_bytes([result[5], result[6]]);

    let Some(length) = command(HCI_READ_BD_ADDR, &[], &mut result) else {
        return fail("read BD_ADDR: no Command Complete");
    };
    if length < 7 || result[0] != 0 {
        return fail("read BD_ADDR: bad response");
    }
    let mut bd_addr = [0u8; 6];
    bd_addr.copy_from_slice(&result[1..7]);

    let Some(length) = command(HCI_READ_BUFFER_SIZE, &[], &mut result) else {
        return fail("read buffer size: no Command Complete");
    };
    if length < 8 || result[0] != 0 {
        return fail("read buffer size: bad response");
    }
    let acl_mtu = u16::from_le_bytes([result[1], result[2]]);
    let sco_mtu = result[3];
    let acl_packets = u16::from_le_bytes([result[4], result[5]]);
    let sco_packets = u16::from_le_bytes([result[6], result[7]]);

    // HCI_Set_Event_Mask: enable all standard events. The controller is allowed
    // to reject unsupported bits; a non-zero status is a real failure.
    let event_mask = [0xFFu8; 8];
    let Some(length) = command(HCI_SET_EVENT_MASK, &event_mask, &mut result) else {
        return fail("set event mask: no Command Complete");
    };
    if length < 1 || result[0] != 0 {
        return fail("set event mask: controller rejected");
    }

    if acl_mtu == 0 || bd_addr == [0; 6] {
        return fail("controller returned an empty identity or ACL MTU");
    }

    unsafe {
        REPORT.initialized = true;
        REPORT.hci_version = hci_version;
        REPORT.hci_revision = hci_revision;
        REPORT.lmp_version = lmp_version;
        REPORT.manufacturer = manufacturer;
        REPORT.bd_addr = bd_addr;
        REPORT.acl_mtu = acl_mtu;
        REPORT.sco_mtu = sco_mtu;
        REPORT.acl_packets = acl_packets;
        REPORT.sco_packets = sco_packets;
        REPORT.error = "ok";
    }
    true
}

pub fn bd_addr_text(report: &Report) -> [u8; 18] {
    let hex = b"0123456789ABCDEF";
    let mut out = [b':'; 18];
    for index in 0..6 {
        let byte = report.bd_addr[5 - index];
        out[index * 3] = hex[(byte >> 4) as usize];
        out[index * 3 + 1] = hex[(byte & 0xF) as usize];
    }
    // 17 address characters plus the trailing NUL.
    out[17] = 0;
    out
}
