//! Host-side unit test for the bulk-only transport pieces in
//! `kernel/src/usb_msc.rs`: the CBW and CSW layouts, the SCSI command bytes,
//! and the error paths a stick produces (stall, wrong signature, timeout,
//! short read).
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same source into a host binary:
//!
//!   rustc --edition 2021 --test tests/usb_storage.rs -o build/usb_storage_test
//!   ./build/usb_storage_test
//!
//! No crate, no target and no device are needed. Nothing here claims a USB
//! stick answered: every byte is one this test wrote itself.

#![allow(dead_code)]

#[path = "../kernel/src/usb_msc.rs"]
mod usb_msc;

use usb_msc::{
    bot_reset_setup, clear_halt_setup, get_max_lun_setup, inquiry, link_from_completion,
    parse_capacity, parse_inquiry, read_10, read_capacity_10, request_sense, sector_count,
    sense_key, set_configuration_setup, test_unit_ready, trimmed, Command, Error, Exchange, Link,
    CBW_BYTES, CBW_SIGNATURE, CSW_BYTES, CSW_SIGNATURE, STATUS_FAILED, STATUS_PASSED, STATUS_PHASE,
};

/// A CSW the tests fill in field by field.
fn csw(tag: u32, residue: u32, status: u8) -> [u8; CSW_BYTES] {
    let mut out = [0u8; CSW_BYTES];
    out[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    out[4..8].copy_from_slice(&tag.to_le_bytes());
    out[8..12].copy_from_slice(&residue.to_le_bytes());
    out[12] = status;
    out
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

// --------------------------------------------------------------------------
// Command block wrapper
// --------------------------------------------------------------------------

#[test]
fn cbw_has_the_specification_layout() {
    let command = read_10(0x0012_3456, 8, 512).expect("READ(10) accepts 8 blocks");
    let exchange = Exchange::new(0xDEAD_BEEF, 0, true, command.data_bytes);
    let cbw = exchange.cbw(command.bytes()).expect("CBW builds");

    assert_eq!(read_u32(&cbw, 0), CBW_SIGNATURE);
    assert_eq!(&cbw[0..4], b"USBC");
    assert_eq!(read_u32(&cbw, 4), 0xDEAD_BEEF, "tag is little-endian");
    assert_eq!(
        read_u32(&cbw, 8),
        4096,
        "dCBWDataTransferLength counts the bytes, not the blocks"
    );
    assert_eq!(cbw[12], 0x80, "bit 7 marks a device-to-host data stage");
    assert_eq!(cbw[13], 0, "LUN 0");
    assert_eq!(cbw[14], 10, "READ(10) has a 10-byte CDB");
    assert_eq!(&cbw[15..25], command.bytes());
    assert_eq!(&cbw[25..CBW_BYTES], &[0u8; 6], "unused CDB bytes are zero");
}

#[test]
fn cbw_marks_an_outgoing_command_and_keeps_a_short_cdb() {
    let command = test_unit_ready();
    let exchange = Exchange::new(7, 2, false, 0);
    let cbw = exchange.cbw(command.bytes()).expect("CBW builds");

    assert_eq!(cbw[12], 0x00, "host-to-device has no direction bit set");
    assert_eq!(cbw[13], 2, "the LUN travels in bCBWLUN");
    assert_eq!(cbw[14], 6);
    assert_eq!(&cbw[15..21], &[0x00; 6]);
    assert_eq!(read_u32(&cbw, 8), 0, "TEST UNIT READY carries no data");
}

#[test]
fn cbw_refuses_an_empty_or_oversized_command() {
    let exchange = Exchange::new(1, 0, true, 0);
    assert_eq!(exchange.cbw(&[]), Err(Error::CodeLen));
    assert_eq!(exchange.cbw(&[0u8; 17]), Err(Error::CodeLen));
    assert!(exchange.cbw(&[0u8; 16]).is_ok(), "16 bytes is the maximum");
}

// --------------------------------------------------------------------------
// SCSI command bytes
// --------------------------------------------------------------------------

fn assert_cb(command: Command, expected: &[u8]) {
    assert_eq!(command.bytes(), expected, "CDB bytes");
    assert_eq!(command.len as usize, expected.len(), "CDB length");
}

#[test]
fn test_unit_ready_is_six_zero_bytes() {
    let command = test_unit_ready();
    assert_cb(command, &[0x00, 0, 0, 0, 0, 0]);
    assert!(!command.in_data);
    assert_eq!(command.data_bytes, 0);
}

#[test]
fn inquiry_asks_for_the_allocation_it_was_given() {
    let command = inquiry(36);
    assert_cb(command, &[0x12, 0, 0, 0, 0, 36]);
    assert!(command.in_data);
    assert_eq!(command.data_bytes, 36);

    let large = inquiry(255);
    assert_cb(large, &[0x12, 0, 0, 0, 0, 255]);

    // Too small for the fields the driver reads: no data at all.
    let refused = inquiry(8);
    assert_eq!(refused.data_bytes, 0);
}

#[test]
fn read_capacity_10_has_the_expected_layout() {
    let command = read_capacity_10();
    assert_cb(command, &[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(command.in_data);
    assert_eq!(command.data_bytes, 8);
}

#[test]
fn read_10_encodes_the_lba_and_block_count_big_endian() {
    let command = read_10(0x0102_0304, 0x0005, 512).expect("READ(10) accepts the request");
    assert_cb(
        command,
        &[0x28, 0, 0x01, 0x02, 0x03, 0x04, 0, 0x00, 0x05, 0],
    );
    assert_eq!(command.data_bytes, 5 * 512);
    assert!(command.in_data);

    let one = read_10(0, 1, 512).expect("READ(10) accepts one block");
    assert_cb(one, &[0x28, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
    assert_eq!(one.data_bytes, 512);

    let high = read_10(0xFFFF_FFFF, 0xFFFF, 512).expect("the top LBA still fits");
    assert_cb(
        high,
        &[0x28, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0xFF, 0xFF, 0],
    );
}

#[test]
fn read_10_refuses_an_empty_request() {
    assert_eq!(read_10(0, 0, 512), Err(Error::Range));
    assert_eq!(read_10(0, 1, 0), Err(Error::Range));
}

#[test]
fn request_sense_asks_for_at_least_eighteen_bytes() {
    let command = request_sense(0);
    assert_cb(command, &[0x03, 0, 0, 0, 18, 0]);
    assert_eq!(command.data_bytes, 18);

    let larger = request_sense(32);
    assert_cb(larger, &[0x03, 0, 0, 0, 32, 0]);
    assert_eq!(larger.data_bytes, 32);
}

// --------------------------------------------------------------------------
// Setup packets
// --------------------------------------------------------------------------

#[test]
fn class_setup_packets_name_the_interface_and_direction() {
    // GET MAX LUN is 0xA1 (class, interface, device to host), one byte.
    assert_eq!(
        get_max_lun_setup(0),
        [0xA1, 0xFE, 0, 0, 0, 0, 1, 0]
    );
    // The bulk-only reset is 0x21: host to device, class, interface, no data.
    assert_eq!(bot_reset_setup(0), [0x21, 0xFF, 0, 0, 0, 0, 0, 0]);
    // A second interface keeps its number in wIndex.
    assert_eq!(get_max_lun_setup(3), [0xA1, 0xFE, 0, 0, 3, 0, 1, 0]);
}

#[test]
fn clear_halt_and_set_configuration_are_standard_requests() {
    assert_eq!(clear_halt_setup(0x81), [0x02, 0x01, 0, 0, 0x81, 0, 0, 0]);
    assert_eq!(clear_halt_setup(0x02), [0x02, 0x01, 0, 0, 0x02, 0, 0, 0]);
    assert_eq!(set_configuration_setup(1), [0x00, 0x09, 1, 0, 0, 0, 0, 0]);
}

// --------------------------------------------------------------------------
// Replies
// --------------------------------------------------------------------------

#[test]
fn inquiry_reply_is_parsed_into_vendor_product_and_revision() {
    let mut data = [0u8; 36];
    data[0] = 0x00; // direct-access block device
    data[1] = 0x80; // removable medium
    data[8..16].copy_from_slice(b"ANGEL   ");
    data[16..32].copy_from_slice(b"USB STICK 2.0   ");
    data[32..36].copy_from_slice(b"1.00");

    let parsed = parse_inquiry(&data).expect("36 bytes are enough");
    assert_eq!(parsed.peripheral, 0x00);
    assert!(parsed.removable);
    assert_eq!(trimmed(&parsed.vendor), b"ANGEL");
    assert_eq!(trimmed(&parsed.product), b"USB STICK 2.0");
    assert_eq!(trimmed(&parsed.revision), b"1.00");

    // A short reply means the transfer was cut, not that the fields are empty.
    assert_eq!(parse_inquiry(&data[..35]), None);
}

#[test]
fn capacity_reply_is_parsed_big_endian() {
    // Last LBA 0x0000_3FFF (16383) and 512-byte blocks: an 8 MiB stick.
    let data = [0x00, 0x00, 0x3F, 0xFF, 0x00, 0x00, 0x02, 0x00];
    let capacity = parse_capacity(&data).expect("8 bytes are enough");
    assert_eq!(capacity.last_lba, 16_383);
    assert_eq!(capacity.block_bytes, 512);
    assert_eq!(sector_count(capacity.last_lba, capacity.block_bytes), Some(16_384));

    // A 2048-byte block device is four 512-byte sectors per block.
    let large = [0, 0, 0x00, 0x0F, 0, 0, 0x08, 0x00];
    let capacity = parse_capacity(&large).expect("8 bytes are enough");
    assert_eq!(capacity.block_bytes, 2048);
    assert_eq!(sector_count(capacity.last_lba, 2048), Some(16 * 4));

    // Zero block length is not a device this block layer can address.
    let zero = [0, 0, 0, 1, 0, 0, 0, 0];
    assert_eq!(parse_capacity(&zero), None);
    assert_eq!(parse_capacity(&data[..7]), None);
    assert_eq!(sector_count(1, 300), None, "300 is not a whole sector");
}

#[test]
fn sense_data_names_the_key_and_the_sense_code() {
    let mut data = [0u8; 18];
    data[0] = 0x70;
    data[2] = 0x02; // not ready
    data[12] = 0x3A; // medium not present
    data[13] = 0x00;
    assert_eq!(sense_key(&data), Some((0x02, 0x3A, 0x00)));

    // Descriptor-format sense data is not parsed here.
    let mut descriptor = [0u8; 18];
    descriptor[0] = 0x72;
    assert_eq!(sense_key(&descriptor), None);
    assert_eq!(sense_key(&data[..10]), None);
}

// --------------------------------------------------------------------------
// One exchange: the four error paths and the good case
// --------------------------------------------------------------------------

#[test]
fn a_passed_exchange_returns_the_byte_count() {
    let exchange = Exchange::new(9, 0, true, 512);
    assert_eq!(exchange.data(Link::Complete), Ok(512));
    assert_eq!(exchange.finish(&csw(9, 0, STATUS_PASSED)), Ok(512));

    let no_data = Exchange::new(10, 0, false, 0);
    assert_eq!(no_data.data(Link::Timeout), Err(Error::Timeout));
    // A command without data never enters the data stage; the CSW decides.
    assert_eq!(no_data.finish(&csw(10, 0, STATUS_PASSED)), Ok(0));
}

#[test]
fn a_stalled_endpoint_is_reported_as_a_stall() {
    let exchange = Exchange::new(1, 0, true, 512);
    assert_eq!(
        link_from_completion(Some(usb_msc::COMPLETE_STALL), 0),
        Link::Stall
    );
    assert_eq!(exchange.data(Link::Stall), Err(Error::Stall));
    assert_eq!(Error::Stall.as_str(), "the device stalled the bulk endpoint");
}

#[test]
fn a_missing_transfer_event_is_a_timeout() {
    assert_eq!(link_from_completion(None, 0), Link::Timeout);
    let exchange = Exchange::new(2, 0, true, 512);
    assert_eq!(exchange.data(Link::Timeout), Err(Error::Timeout));
    assert_eq!(
        Error::Timeout.as_str(),
        "no transfer event arrived in time"
    );
}

#[test]
fn a_wrong_signature_is_refused_before_the_tag_is_read() {
    let exchange = Exchange::new(3, 0, true, 512);
    let mut reply = csw(3, 0, STATUS_PASSED);
    reply[0] = b'X';
    assert_eq!(exchange.finish(&reply), Err(Error::Signature));
    assert_eq!(
        Error::Signature.as_str(),
        "command status wrapper signature is not USBS"
    );

    // The same bytes with the right signature do pass, so the test above
    // failed on the signature and nothing else.
    reply[0..4].copy_from_slice(&CSW_SIGNATURE.to_le_bytes());
    assert_eq!(exchange.finish(&reply), Ok(512));
}

#[test]
fn a_reply_for_another_command_is_refused() {
    let exchange = Exchange::new(4, 0, true, 512);
    assert_eq!(
        exchange.finish(&csw(5, 0, STATUS_PASSED)),
        Err(Error::Tag)
    );
}

#[test]
fn a_short_read_is_reported_with_both_numbers() {
    let exchange = Exchange::new(6, 0, true, 1024);

    // The transfer event already says fewer bytes moved.
    assert_eq!(
        exchange.data(Link::Short { moved: 512 }),
        Err(Error::ShortRead {
            expected: 1024,
            moved: 512
        })
    );
    // A residue in the CSW says the same thing after a "successful" event.
    assert_eq!(
        exchange.finish(&csw(6, 512, STATUS_PASSED)),
        Err(Error::ShortRead {
            expected: 1024,
            moved: 512
        })
    );
    // A short packet that still filled the buffer is not an error.
    assert_eq!(exchange.data(Link::Short { moved: 1024 }), Ok(1024));
    // A residue larger than the transfer is impossible; refuse it.
    assert_eq!(exchange.finish(&csw(6, 2048, STATUS_PASSED)), Err(Error::Range));
}

#[test]
fn failed_and_phase_error_statuses_are_separate() {
    let exchange = Exchange::new(7, 0, true, 512);
    assert_eq!(exchange.finish(&csw(7, 0, STATUS_FAILED)), Err(Error::Failed));
    assert_eq!(exchange.finish(&csw(7, 0, STATUS_PHASE)), Err(Error::Phase));
    assert_eq!(exchange.finish(&csw(7, 0, 3)), Err(Error::Protocol));
    assert_eq!(
        Error::Phase.as_str(),
        "the device reported a phase error"
    );
}

#[test]
fn other_completion_codes_are_a_generic_io_failure() {
    assert_eq!(link_from_completion(Some(4), 0), Link::Failed);
    assert_eq!(link_from_completion(Some(17), 0), Link::Failed);
    let exchange = Exchange::new(8, 0, true, 512);
    assert_eq!(exchange.data(Link::Failed), Err(Error::Io));
    assert_eq!(
        link_from_completion(Some(usb_msc::COMPLETE_SHORT_PACKET), 120),
        Link::Short { moved: 120 }
    );
}
