//! Host-side tests for runtime USB hot plug: the port event parser, the busy
//! port refusal, the single-device disconnect, dropped transfers for a removed
//! slot, slot reuse after a disconnect and the descriptor class decision.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/usb_hotplug.rs -o build/usb_hotplug_test
//!   ./build/usb_hotplug_test
//!
//! Nothing here claims a real port event arrived: every status word and every
//! descriptor byte is one this test wrote itself. What still needs a real
//! machine and a real device is listed in docs/architecture/usb.md.

#![allow(dead_code)]

#[path = "../kernel/src/usb_endpoints.rs"]
mod usb_endpoints;

#[path = "../kernel/src/usb_hotplug.rs"]
mod usb_hotplug;

#[path = "../kernel/src/usb_class.rs"]
mod usb_class;

use usb_class::{classify, scan_configuration, scan_storage, DeviceClass, Role};
use usb_endpoints::{Kind, Table, MAX_DEVICES, NO_DEVICE};
use usb_hotplug::{
    arm_after_connect, event_port, plan_connect, plan_disconnect, port_action, slot_target,
    transfer_target, ConnectPlan, PortAction, PORTSC_CCS, PORTSC_CSC,
};

const PORTSC_PLC: u32 = 1 << 22;

/// One config descriptor header plus the interfaces and endpoints after it.
fn configuration(value: u8, body: &[u8]) -> Vec<u8> {
    let total = (9 + body.len()) as u16;
    let mut header = vec![0u8; 9];
    header[0] = 9;
    header[1] = 2;
    header[2] = (total & 0xFF) as u8;
    header[3] = (total >> 8) as u8;
    header[4] = 1;
    header[5] = value;
    header.extend_from_slice(body);
    header
}

fn interface(number: u8, class: u8, subclass: u8, protocol: u8) -> Vec<u8> {
    vec![9, 4, number, 0, 1, class, subclass, protocol, 0]
}

fn endpoint(address: u8, attributes: u8, max_packet: u16, interval: u8) -> Vec<u8> {
    vec![
        7,
        5,
        address,
        attributes,
        (max_packet & 0xFF) as u8,
        (max_packet >> 8) as u8,
        interval,
    ]
}

fn keyboard_descriptor() -> Vec<u8> {
    let mut body = interface(0, 0x03, 0x01, 0x01);
    body.extend_from_slice(&endpoint(0x81, 0x03, 8, 10));
    configuration(1, &body)
}

fn mouse_descriptor() -> Vec<u8> {
    let mut body = interface(0, 0x03, 0x01, 0x02);
    body.extend_from_slice(&endpoint(0x82, 0x03, 4, 8));
    configuration(1, &body)
}

fn storage_descriptor() -> Vec<u8> {
    let mut body = interface(0, 0x08, 0x06, 0x50);
    body.extend_from_slice(&endpoint(0x81, 0x02, 512, 0));
    body.extend_from_slice(&endpoint(0x02, 0x02, 512, 0));
    configuration(1, &body)
}

fn hub_descriptor() -> Vec<u8> {
    let mut body = interface(0, 0x09, 0x00, 0x00);
    body.extend_from_slice(&endpoint(0x81, 0x03, 1, 12));
    configuration(1, &body)
}

fn report_hid_descriptor() -> Vec<u8> {
    let mut body = interface(0, 0x03, 0x01, 0x00);
    body.extend_from_slice(&endpoint(0x81, 0x03, 64, 10));
    configuration(1, &body)
}

fn composite_keyboard_and_storage() -> Vec<u8> {
    let mut body = interface(0, 0x03, 0x01, 0x01);
    body.extend_from_slice(&endpoint(0x81, 0x03, 8, 10));
    body.extend_from_slice(&interface(1, 0x08, 0x06, 0x50));
    body.extend_from_slice(&endpoint(0x82, 0x02, 512, 0));
    body.extend_from_slice(&endpoint(0x03, 0x02, 512, 0));
    configuration(1, &body)
}

/// Two storage devices: port 2 in slot 1, port 3 in slot 2, both endpoint
/// 0x81/0x02 with the same DCIs 3 and 2.
fn two_sticks() -> Table {
    let mut table = Table::new();
    let first = table.claim(2).expect("port 2 claims an entry");
    table.set_kind(first, Kind::Storage);
    table.set_slot(first, 1);
    table.set_bulk(first, 3, 2, 0x81, 0x02, 0);
    let second = table.claim(3).expect("port 3 claims an entry");
    table.set_kind(second, Kind::Storage);
    table.set_slot(second, 2);
    table.set_bulk(second, 3, 2, 0x81, 0x02, 1);
    table
}

// --------------------------------------------------------------------------
// Port event parser
// --------------------------------------------------------------------------

#[test]
fn port_event_number_is_bits_31_to_24() {
    assert_eq!(event_port(0), 0);
    assert_eq!(event_port(2u64 << 24), 2);
    assert_eq!(event_port((5u64 << 24) | 0x00FF_FFFF), 5);
    assert_eq!(
        event_port(0x00FF_FFFF),
        0,
        "bits below 24 must not become a port number"
    );
}

#[test]
fn port_action_reads_connect_and_disconnect_from_csc_and_ccs() {
    assert_eq!(
        port_action(2, PORTSC_CSC | PORTSC_CCS),
        PortAction::Connect(2)
    );
    assert_eq!(port_action(4, PORTSC_CSC), PortAction::Disconnect(4));
    assert_eq!(
        port_action(3, PORTSC_CSC | PORTSC_PLC),
        PortAction::Disconnect(3),
        "a disconnect can carry other change bits too"
    );
    assert_eq!(
        port_action(3, PORTSC_PLC),
        PortAction::Ignore,
        "a link change without CSC is not a connect or a disconnect"
    );
    assert_eq!(port_action(3, PORTSC_CCS), PortAction::Ignore);
    assert_eq!(port_action(0, PORTSC_CSC | PORTSC_CCS), PortAction::Ignore);
}

// --------------------------------------------------------------------------
// Connect, busy port, table full
// --------------------------------------------------------------------------

#[test]
fn connect_on_a_busy_port_is_refused_before_any_state_changes() {
    let mut table = two_sticks();
    assert!(table.port_busy(2));
    assert_eq!(plan_connect(&mut table, 2), ConnectPlan::RefusedBusy);

    let first = table.get(0).expect("the working stick keeps its entry");
    assert_eq!(first.slot, 1);
    assert_eq!(first.dci, 3);
    assert_eq!(first.dci_out, 2);
    assert!(first.attached);
    assert_eq!(table.get(1).expect("the other stick").slot, 2);
    assert_eq!(
        table.to_arm().count,
        0,
        "nothing was reclassified by the refused connect"
    );
}

#[test]
fn connect_on_a_free_port_claims_the_next_entry() {
    let mut table = two_sticks();
    assert!(!table.port_busy(4));
    assert_eq!(plan_connect(&mut table, 4), ConnectPlan::Attach(2));
    assert!(table.port_busy(4));
    assert_eq!(table.get(2).unwrap().port, 4);
    assert_eq!(table.get(2).unwrap().slot, 0, "slot comes from Enable Slot");
}

#[test]
fn connect_is_refused_when_the_table_is_full() {
    let mut table = Table::new();
    let mut port = 1u8;
    while plan_connect(&mut table, port) == ConnectPlan::Attach((port - 1) as usize) {
        port += 1;
        if port > MAX_DEVICES as u8 {
            break;
        }
    }
    assert_eq!(port, MAX_DEVICES as u8 + 1);
    assert_eq!(
        plan_connect(&mut table, port),
        ConnectPlan::RefusedFull,
        "a fifth attached device does not overwrite an entry"
    );
    assert_eq!(table.get(0).unwrap().port, 1);
}

// --------------------------------------------------------------------------
// Disconnect one device, keep the other
// --------------------------------------------------------------------------

#[test]
fn disconnect_marks_only_that_device_gone_and_leaves_the_other_working() {
    let mut table = two_sticks();
    let removed = plan_disconnect(&mut table, 2);
    assert_eq!(removed.as_slice(), &[0]);

    let gone = table.get(0).expect("the removed entry is still listed");
    assert!(!gone.attached);
    assert_eq!(gone.slot, 0);
    assert_eq!(gone.dci, 0);
    assert_eq!(gone.dci_out, 0);
    assert_eq!(gone.in_address, 0);
    assert_eq!(gone.out_address, 0);
    assert_eq!(gone.interface, 0);
    assert_eq!(gone.port, 2, "the entry keeps the port for usbdev");
    assert_eq!(gone.kind, Kind::Storage);
    assert!(!table.port_busy(2), "the freed port is free again");

    let other = table.get(1).expect("the other stick is untouched");
    assert!(other.attached);
    assert_eq!(other.port, 3);
    assert_eq!(other.slot, 2);
    assert_eq!(other.dci, 3);
    assert_eq!(other.dci_out, 2);
    assert_eq!(other.in_address, 0x81);
    assert_eq!(other.out_address, 0x02);
    assert_eq!(other.interface, 1);
    assert!(table.port_busy(3));
    assert_eq!(slot_target(&table, 2), Some(1));
    assert_eq!(transfer_target(&table, 2, 3), Some(1));
    assert_eq!(transfer_target(&table, 2, 2), Some(1));

    assert_eq!(
        plan_disconnect(&mut table, 2).count,
        0,
        "a second disconnect of the same port changes nothing"
    );
    assert_eq!(table.get(1).unwrap().slot, 2);
}

#[test]
fn transfer_for_a_removed_slot_is_dropped() {
    let mut table = Table::new();
    let keyboard = table.claim(1).unwrap();
    table.set_kind(keyboard, Kind::Keyboard);
    table.set_slot(keyboard, 5);
    table.set_interrupt(keyboard, 3);
    let stick = table.claim(2).unwrap();
    table.set_kind(stick, Kind::Storage);
    table.set_slot(stick, 6);
    table.set_bulk(stick, 3, 2, 0x81, 0x02, 0);

    assert_eq!(transfer_target(&table, 5, 3), Some(0), "keyboard event");
    assert_eq!(transfer_target(&table, 6, 3), Some(1), "stick event");

    plan_disconnect(&mut table, 1);
    assert_eq!(
        transfer_target(&table, 5, 3),
        None,
        "a transfer for the removed keyboard slot has no target"
    );
    assert_eq!(
        slot_target(&table, 5),
        None,
        "a wait on the removed slot ends instead of hanging"
    );
    assert_eq!(
        table.to_arm().count,
        0,
        "the removed keyboard is not armed again"
    );
    assert_eq!(table.first_of(Kind::Keyboard), None);
    assert_eq!(
        transfer_target(&table, 6, 2),
        Some(1),
        "the other device keeps its endpoint"
    );
    assert_eq!(transfer_target(&table, 9, 3), None, "unknown slot");
}

// --------------------------------------------------------------------------
// Slot reuse
// --------------------------------------------------------------------------

#[test]
fn slot_and_entry_are_reused_after_a_disconnect() {
    let mut table = two_sticks();
    plan_disconnect(&mut table, 2);
    assert_eq!(slot_target(&table, 1), None);

    // The detached entry is claimed again, not a fifth index beyond the table.
    assert_eq!(plan_connect(&mut table, 2), ConnectPlan::Attach(0));
    let reused = table.get(0).unwrap();
    assert!(reused.attached);
    assert_eq!(reused.port, 2);
    assert_eq!(reused.slot, 0, "the old slot is not carried over");
    assert_eq!(reused.dci, 0);

    // The controller hands the freed slot id to the new device, which gets its
    // own kind and endpoints.
    table.set_kind(0, Kind::Keyboard);
    table.set_slot(0, 1);
    table.set_interrupt(0, 3);
    assert_eq!(slot_target(&table, 1), Some(0));
    assert_eq!(transfer_target(&table, 1, 3), Some(0));
    assert_eq!(table.first_of(Kind::Keyboard), Some(0));
    assert_eq!(table.to_arm().as_slice(), &[0]);

    // The device on the other port still owns slot 2 and its bulk endpoints.
    assert_eq!(slot_target(&table, 2), Some(1));
    assert_eq!(transfer_target(&table, 2, 2), Some(1));
    assert_eq!(table.get(1).unwrap().port, 3);
    assert_eq!(table.get(1).unwrap().slot, 2);
}

#[test]
fn a_refused_connect_on_a_reused_port_does_not_touch_the_new_device() {
    let mut table = two_sticks();
    plan_disconnect(&mut table, 2);
    assert_eq!(plan_connect(&mut table, 2), ConnectPlan::Attach(0));
    table.set_slot(0, 1);
    table.set_kind(0, Kind::Mouse);
    table.set_interrupt(0, 3);

    assert_eq!(plan_connect(&mut table, 2), ConnectPlan::RefusedBusy);
    assert_eq!(table.get(0).unwrap().slot, 1);
    assert_eq!(table.get(0).unwrap().kind, Kind::Mouse);
    assert_eq!(table.get(0).unwrap().dci, 3);
}

// --------------------------------------------------------------------------
// Class decision per device
// --------------------------------------------------------------------------

#[test]
fn class_decision_picks_keyboard_mouse_storage_or_unsupported() {
    let keyboard = keyboard_descriptor();
    let parsed = scan_configuration(&keyboard).expect("keyboard descriptor");
    assert_eq!(parsed.1, Role::Keyboard);
    assert_eq!(parsed.0.interface, 0);
    assert_eq!(parsed.0.endpoint, 0x81);
    assert_eq!(parsed.0.max_packet, 8);
    assert_eq!(parsed.0.interval, 10);
    assert!(matches!(classify(&keyboard), DeviceClass::Keyboard(_)));

    let mouse = mouse_descriptor();
    let parsed = scan_configuration(&mouse).expect("mouse descriptor");
    assert_eq!(parsed.1, Role::Mouse);
    assert_eq!(parsed.0.endpoint, 0x82);
    assert!(matches!(classify(&mouse), DeviceClass::Mouse(_)));

    let storage = storage_descriptor();
    let parsed = scan_storage(&storage).expect("storage descriptor");
    assert_eq!(parsed.interface, 0);
    assert_eq!(parsed.in_address, 0x81);
    assert_eq!(parsed.out_address, 0x02);
    assert_eq!(parsed.packet(3), (512, 512));
    match classify(&storage) {
        DeviceClass::Storage(msc) => assert_eq!(msc.out_address, 0x02),
        other => panic!("storage classified as {:?}", other),
    }

    assert_eq!(classify(&hub_descriptor()), DeviceClass::Unsupported);
    let report = report_hid_descriptor();
    let parsed = scan_configuration(&report).expect("report protocol HID");
    assert_eq!(parsed.1, Role::Report);
    assert_eq!(parsed.0.protocol, 0);
    assert!(matches!(classify(&report), DeviceClass::Report(_)));
    assert_eq!(classify(&[]), DeviceClass::Unsupported);
}

#[test]
fn hid_wins_on_a_composite_device_and_storage_is_never_armed_as_hid() {
    let composite = composite_keyboard_and_storage();
    match classify(&composite) {
        DeviceClass::Keyboard(interface) => assert_eq!(interface.protocol, 1),
        other => panic!("composite classified as {:?}", other),
    }

    // The same storage descriptor stays storage, and neither the class nor the
    // connect rule ever arms it as a HID interrupt endpoint.
    assert!(matches!(
        classify(&storage_descriptor()),
        DeviceClass::Storage(_)
    ));
    assert!(!Kind::Storage.arms_interrupt());
    assert!(!arm_after_connect(Kind::Storage, false));
    assert!(!arm_after_connect(Kind::Storage, true));

    // A HID device is armed only after the boot scan finished.
    assert!(!arm_after_connect(Kind::Keyboard, false));
    assert!(!arm_after_connect(Kind::Mouse, false));
    assert!(!arm_after_connect(Kind::Pending, true));
    assert!(arm_after_connect(Kind::Keyboard, true));
    assert!(arm_after_connect(Kind::Mouse, true));
}

#[test]
fn a_keyboard_armed_after_scan_keeps_the_rules_of_the_endpoint_table() {
    let mut table = Table::new();
    let keyboard = table.claim(1).unwrap();
    table.set_kind(keyboard, Kind::Keyboard);
    table.set_slot(keyboard, 1);
    table.set_interrupt(keyboard, 3);
    let stick = table.claim(2).unwrap();
    table.set_kind(stick, Kind::Storage);
    table.set_slot(stick, 2);
    table.set_bulk(stick, 3, 2, 0x81, 0x02, 0);
    assert_eq!(table.to_arm().as_slice(), &[0]);
    assert_eq!(NO_DEVICE, 0xFF);
}
