//! ANGEL USB HOTPLUG — the pure rules for a root port that changes after boot.
//!
//! The controller reports a Root Hub Port Status Change Event with the port
//! number in bits 31:24 of the parameter dword. The port register `PORTSC`
//! says whether the change was a connect (`CSC` and `CCS` set) or a disconnect
//! (`CSC` set and `CCS` clear). A change of another bit is acknowledged by the
//! driver but does not start enumeration.
//!
//! The table rules live in `usb_endpoints.rs`; this file decides what to do
//! with them. It needs no controller, so `tests/usb_hotplug.rs` compiles it and
//! the endpoint table into a host binary unchanged.

use super::usb_endpoints::{Kind, Listed, Table};

pub const PORTSC_CCS: u32 = 1 << 0;
pub const PORTSC_CSC: u32 = 1 << 17;
/// Root Hub Port Status Change Event: port number in bits 31:24.
pub const EVENT_PORT_SHIFT: u32 = 24;

/// What one port status read asks the driver to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PortAction {
    /// No connect or disconnect change bit; only acknowledge the port.
    Ignore,
    Connect(u8),
    Disconnect(u8),
}

/// Port number from a port status event parameter dword. Zero means none.
pub fn event_port(param: u64) -> u8 {
    ((param >> EVENT_PORT_SHIFT) & 0xFF) as u8
}

/// Classify one `PORTSC` read. Only the connect change bit starts or ends a
/// device; all other change bits (reset, over-current, link state) are ignored.
pub fn port_action(port: u8, portsc: u32) -> PortAction {
    if port == 0 || portsc & PORTSC_CSC == 0 {
        return PortAction::Ignore;
    }
    if portsc & PORTSC_CCS != 0 {
        PortAction::Connect(port)
    } else {
        PortAction::Disconnect(port)
    }
}

/// Outcome of a connect event before any controller command runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ConnectPlan {
    /// The port is free and `device` is the table entry to enumerate into.
    Attach(usize),
    /// A device is already attached to that root port. Refuse the event.
    RefusedBusy,
    /// The endpoint table is full.
    RefusedFull,
}

/// Decide whether a connect event may claim a table entry. A busy port is
/// refused before anything is reset or addressed, so devices already working
/// keep their slot and endpoints.
pub fn plan_connect(table: &mut Table, port: u8) -> ConnectPlan {
    if port == 0 {
        return ConnectPlan::RefusedBusy;
    }
    if table.port_busy(port) {
        return ConnectPlan::RefusedBusy;
    }
    match table.claim(port) {
        Some(device) => ConnectPlan::Attach(device),
        None => ConnectPlan::RefusedFull,
    }
}

/// Mark only the device on `port` gone and release its slot and endpoints.
/// Other ports keep their entries.
pub fn plan_disconnect(table: &mut Table, port: u8) -> Listed {
    table.detach_port(port)
}

/// Resolve a transfer event to its device. Both slot and endpoint have to
/// match an attached entry, so an event for a removed slot is dropped.
pub fn transfer_target(table: &Table, slot: u8, dci: u8) -> Option<usize> {
    table.find(slot, dci)
}

/// Resolve a slot-only wait. A slot that was released is no longer attached.
pub fn slot_target(table: &Table, slot: u8) -> Option<usize> {
    table.find_slot(slot)
}

/// Whether a connect event may arm this device's interrupt endpoint. HID
/// devices are armed only after the boot scan finished; a storage device is
/// never armed as HID.
pub fn arm_after_connect(kind: Kind, scan_done: bool) -> bool {
    scan_done && kind.arms_interrupt()
}
