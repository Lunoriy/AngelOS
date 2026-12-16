//! Host-side unit test for the USB storage path that needs no controller:
//! the bulk-only wire format in `kernel/src/usb_msc.rs`, the block layer in
//! `kernel/src/usb_block.rs` over a fake transport, and the per-device
//! endpoint table in `kernel/src/usb_endpoints.rs`.
//!
//! The kernel is `no_std` and bare metal, so `cargo test` cannot run its
//! modules. This test compiles the same sources into a host binary:
//!
//!   rustc --edition 2021 --test tests/usb_storage.rs -o build/usb_storage_test
//!   ./build/usb_storage_test
//!
//! No crate, no target and no device are needed. Nothing here claims a USB
//! stick answered: every byte is one this test wrote itself. What needs a real
//! stick is listed in docs/architecture/usb-storage.md.

#![allow(dead_code)]

#[path = "../kernel/src/usb_msc.rs"]
mod usb_msc;

#[path = "../kernel/src/usb_block.rs"]
mod usb_block;

#[path = "../kernel/src/usb_endpoints.rs"]
mod usb_endpoints;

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
    assert_cb(command, &[0x12, 0, 0, 0, 36, 0]);
    assert!(command.in_data);
    assert_eq!(command.data_bytes, 36);

    let large = inquiry(255);
    assert_cb(large, &[0x12, 0, 0, 0, 255, 0]);

    // Too small or too large for the one-byte allocation field: no data at all.
    let refused = inquiry(8);
    assert_eq!(refused.data_bytes, 0);
    let too_large = inquiry(256);
    assert_eq!(too_large.data_bytes, 0);
    assert_cb(too_large, &[0x00, 0, 0, 0, 0, 0]);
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
// --------------------------------------------------------------------------
// The block layer, over a fake stick
// --------------------------------------------------------------------------
//
// `usb_block::Transport` is the one seam between the block layer and the
// driver. The fake below answers INQUIRY, READ CAPACITY(10) and READ(10) from
// memory and can stall, shorten a data stage or leave the port. It proves the
// decisions of the block layer; it says nothing about a real stick.

use usb_block::{Geometry, Transport};
use usb_endpoints::{Kind, Table, MAX_DEVICES, NO_DEVICE};

const VENDOR: &[u8; 8] = b"ANGEL   ";
const PRODUCT: &[u8; 16] = b"USB STICK 2.0   ";
const REVISION: &[u8; 4] = b"1.00";

/// One-shot trouble the fake injects into the next matching command.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    /// The endpoint halted.
    Stall,
    /// The data stage moved only this many bytes.
    ShortData(usize),
    /// The device refused the command.
    Failed,
}

/// A stick that lives in memory. `blocks` is the medium size, `block_bytes`
/// the logical block length READ CAPACITY(10) reports.
struct FakeStick {
    blocks: u32,
    block_bytes: u32,
    attached: bool,
    resets: u32,
    executed: u32,
    reads: Vec<(u32, u16)>,
    fault: Option<Fault>,
    /// SCSI opcode the fault applies to; 0 means whatever comes next.
    fault_on: u8,
    /// The stick leaves its port after this many commands.
    removed_after: Option<u32>,
}

impl FakeStick {
    fn new(blocks: u32, block_bytes: u32) -> Self {
        FakeStick {
            blocks,
            block_bytes,
            attached: true,
            resets: 0,
            executed: 0,
            reads: Vec::new(),
            fault: None,
            fault_on: 0,
            removed_after: None,
        }
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

/// The sector `lba` of the fake medium: byte `i` holds `lba + i`, truncated
/// to eight bits, so every byte of every sector is different from its
/// neighbour and from the same offset in the next sector.
fn fake_sector(lba: u32) -> [u8; 512] {
    let mut out = [0u8; 512];
    for (offset, byte) in out.iter_mut().enumerate() {
        *byte = (lba as u8).wrapping_add(offset as u8);
    }
    out
}

fn inquiry_reply() -> Vec<u8> {
    let mut data = vec![0u8; 36];
    data[0] = 0x00; // direct-access block device
    data[1] = 0x80; // removable
    data[8..16].copy_from_slice(VENDOR);
    data[16..32].copy_from_slice(PRODUCT);
    data[32..36].copy_from_slice(REVISION);
    data
}

impl Transport for FakeStick {
    fn execute(&mut self, command: Command, out: &mut [u8]) -> Result<usize, Error> {
        if !self.attached {
            return Err(Error::Removed);
        }
        self.executed += 1;
        let cb = command.bytes();
        let opcode = cb[0];
        let fault = if self.fault_on == 0 || self.fault_on == opcode {
            self.fault.take()
        } else {
            None
        };
        let result = match fault {
            Some(Fault::Stall) => Err(Error::Stall),
            Some(Fault::Failed) => Err(Error::Failed),
            other => {
                let data = match opcode {
                    // INQUIRY
                    0x12 => inquiry_reply(),
                    // READ CAPACITY(10)
                    0x25 => {
                        let mut data = vec![0u8; 8];
                        data[0..4].copy_from_slice(&(self.blocks - 1).to_be_bytes());
                        data[4..8].copy_from_slice(&self.block_bytes.to_be_bytes());
                        data
                    }
                    // READ(10)
                    0x28 => {
                        let lba = be32(&cb[2..6]);
                        let blocks = be16(&cb[7..9]) as u32;
                        self.reads.push((lba, blocks as u16));
                        let mut data = Vec::new();
                        for block in 0..blocks {
                            let sector = fake_sector(lba + block);
                            data.extend_from_slice(&sector[..self.block_bytes as usize]);
                        }
                        data
                    }
                    _ => return Err(Error::Io),
                };
                let fit = data.len().min(out.len());
                let moved = match other {
                    Some(Fault::ShortData(bytes)) => bytes.min(fit),
                    _ => fit,
                };
                out[..moved].copy_from_slice(&data[..moved]);
                Ok(moved)
            }
        };
        if let Some(limit) = self.removed_after {
            if self.executed >= limit {
                self.attached = false;
            }
        }
        result
    }

    fn reset(&mut self) -> Result<(), Error> {
        self.resets += 1;
        Ok(())
    }

    fn attached(&self) -> bool {
        self.attached
    }
}

fn probed(stick: &mut FakeStick) -> Geometry {
    usb_block::probe(stick).expect("the fake stick answers INQUIRY and READ CAPACITY")
}

#[test]
fn probe_reads_inquiry_then_read_capacity() {
    let mut stick = FakeStick::new(2048, 512);
    let geometry = probed(&mut stick);

    assert_eq!(geometry.vendor, *VENDOR);
    assert_eq!(trimmed(&geometry.vendor), b"ANGEL");
    assert_eq!(trimmed(&geometry.product), b"USB STICK 2.0");
    assert_eq!(trimmed(&geometry.revision), b"1.00");
    assert!(geometry.removable, "bit 7 of byte 1 of the INQUIRY reply");
    assert_eq!(geometry.last_lba, 2047);
    assert_eq!(geometry.block_bytes, 512);
    assert_eq!(geometry.sectors, 2048, "the last block counts as well");
    assert!(geometry.sector_ok());
    assert_eq!(geometry.mib(), 1);
    assert_eq!(stick.executed, 2, "probe sends INQUIRY and READ CAPACITY");
    assert_eq!(stick.resets, 0);
}

#[test]
fn probe_refuses_a_short_inquiry() {
    let mut stick = FakeStick::new(64, 512);
    stick.fault_on = 0x12;
    stick.fault = Some(Fault::ShortData(20));

    assert_eq!(
        usb_block::probe(&mut stick),
        Err(Error::ShortRead {
            expected: 36,
            moved: 20
        })
    );
    assert_eq!(stick.executed, 1, "probe stops before READ CAPACITY");
    assert_eq!(stick.resets, 0, "a short reply is not a stall");
}

#[test]
fn probe_refuses_a_block_length_the_block_layer_cannot_address() {
    // 520 bytes is not a whole number of 512-byte sectors.
    let mut stick = FakeStick::new(64, 520);
    assert_eq!(usb_block::probe(&mut stick), Err(Error::Range));

    // 4096 bytes is addressable, but the block layer is 512-byte sectors only.
    let mut stick = FakeStick::new(64, 4096);
    let geometry = probed(&mut stick);
    assert_eq!(geometry.block_bytes, 4096);
    assert_eq!(geometry.sectors, 64 * 8);
    assert!(!geometry.sector_ok());
}

#[test]
fn read_one_sector_returns_the_requested_block() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.reads.clear();

    let mut out = [0u8; 512];
    assert_eq!(usb_block::read(&mut stick, &geometry, 5, 1, &mut out), Ok(()));
    assert_eq!(stick.reads, vec![(5, 1)], "one READ(10) of one block");
    assert_eq!(out, fake_sector(5));
}

#[test]
fn read_splits_a_long_request_into_page_sized_commands() {
    let mut stick = FakeStick::new(512, 512);
    let geometry = probed(&mut stick);
    stick.reads.clear();

    // Nine blocks do not fit one 4096-byte data stage.
    let mut out = [0u8; 9 * 512];
    assert_eq!(usb_block::read(&mut stick, &geometry, 100, 9, &mut out), Ok(()));
    assert_eq!(
        stick.reads,
        vec![(100, 8), (108, 1)],
        "eight blocks, then the one that is left"
    );
    assert_eq!(&out[..512], &fake_sector(100)[..]);
    assert_eq!(&out[7 * 512..8 * 512], &fake_sector(107)[..]);
    assert_eq!(&out[8 * 512..], &fake_sector(108)[..]);
}

#[test]
fn read_refuses_requests_it_cannot_serve() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.reads.clear();

    let mut small = [0u8; 256];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 0, 1, &mut small),
        Err(Error::Range),
        "the buffer is smaller than one block"
    );
    let mut out = [0u8; 1024];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, u32::MAX as u64, 2, &mut out),
        Err(Error::Range),
        "the last LBA would pass the READ(10) range"
    );
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 0, 0, &mut []),
        Ok(()),
        "zero blocks is a successful read of nothing"
    );
    assert!(stick.reads.is_empty(), "none of these sent a command");
}

#[test]
fn read_reports_a_short_data_stage() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.fault_on = 0x28;
    stick.fault = Some(Fault::ShortData(400));

    let mut out = [0u8; 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 7, 1, &mut out),
        Err(Error::ShortRead {
            expected: 512,
            moved: 400
        })
    );
    assert_eq!(stick.resets, 0, "a short reply is not a stall");
}

#[test]
fn a_short_block_stops_the_read_before_the_next_command() {
    let mut stick = FakeStick::new(512, 512);
    let geometry = probed(&mut stick);
    stick.reads.clear();
    stick.fault_on = 0x28;
    stick.fault = Some(Fault::ShortData(4000));

    let mut out = [0u8; 9 * 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 100, 9, &mut out),
        Err(Error::ShortRead {
            expected: 4096,
            moved: 4000
        })
    );
    assert_eq!(
        stick.reads,
        vec![(100, 8)],
        "the second command is not sent after the first one came back short"
    );
}

#[test]
fn stall_resets_the_transport_once_and_the_next_read_works() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.fault_on = 0x28;
    stick.fault = Some(Fault::Stall);

    let mut out = [0u8; 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 1, 1, &mut out),
        Err(Error::Stall)
    );
    assert_eq!(
        stick.resets, 1,
        "a stall clears both halts and resets the transport once"
    );

    assert_eq!(usb_block::read(&mut stick, &geometry, 1, 1, &mut out), Ok(()));
    assert_eq!(out, fake_sector(1));
    assert_eq!(stick.resets, 1, "the recovered device is not reset again");
}

#[test]
fn a_stalled_probe_resets_before_it_reports() {
    let mut stick = FakeStick::new(64, 512);
    stick.fault_on = 0x12;
    stick.fault = Some(Fault::Stall);

    assert_eq!(usb_block::probe(&mut stick), Err(Error::Stall));
    assert_eq!(stick.resets, 1);
}

#[test]
fn reading_stops_when_the_stick_leaves_its_port() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.reads.clear();
    // Two commands for the probe; the stick is gone after the third.
    stick.removed_after = Some(3);

    let mut out = [0u8; 16 * 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 0, 16, &mut out),
        Err(Error::Removed)
    );
    assert_eq!(
        stick.reads,
        vec![(0, 8)],
        "no command was sent to the stick after it left"
    );
    assert_eq!(stick.resets, 0, "a removed device is not reset");
    assert!(!stick.attached());
}

#[test]
fn a_removed_stick_refuses_the_next_command_without_waiting() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.attached = false;
    let before = stick.executed;

    let mut out = [0u8; 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 0, 1, &mut out),
        Err(Error::Removed)
    );
    assert_eq!(
        stick.executed, before,
        "nothing was sent to a stick that is already gone"
    );
    assert_eq!(stick.resets, 0);
}

#[test]
fn device_errors_pass_through_without_a_reset() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.fault_on = 0x28;
    stick.fault = Some(Fault::Failed);

    let mut out = [0u8; 512];
    assert_eq!(
        usb_block::read(&mut stick, &geometry, 2, 1, &mut out),
        Err(Error::Failed)
    );
    assert_eq!(stick.resets, 0, "only a stall asks for a reset");
}

// --------------------------------------------------------------------------
// Endpoint state per device
// --------------------------------------------------------------------------

/// One stick on port 2, one on port 3, both with endpoint 1 bulk IN and
/// endpoint 2 bulk OUT: the same endpoint numbers in different slots.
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
    assert_eq!((first, second), (0, 1));
    table
}

#[test]
fn every_claimed_device_gets_its_own_entry() {
    let mut table = Table::new();
    let keyboard = table.claim(1).expect("first entry");
    let stick = table.claim(2).expect("second entry");
    let mouse = table.claim(3).expect("third entry");
    assert_eq!((keyboard, stick, mouse), (0, 1, 2), "entry index is device index");

    table.set_kind(keyboard, Kind::Keyboard);
    table.set_kind(stick, Kind::Storage);
    table.set_kind(mouse, Kind::Mouse);
    table.set_slot(keyboard, 1);
    table.set_slot(stick, 2);
    table.set_slot(mouse, 3);
    table.set_interrupt(keyboard, 3);
    table.set_bulk(stick, 4, 5, 0x81, 0x02, 0);
    table.set_interrupt(mouse, 3);

    assert_eq!(table.slot(0), 1);
    assert_eq!(table.slot(1), 2);
    assert_eq!(table.get(1).unwrap().port, 2);
    assert_eq!(table.get(1).unwrap().dci, 4, "stick bulk IN is its own entry");
    assert_eq!(table.get(1).unwrap().dci_out, 5);
    assert_eq!(table.get(0).unwrap().dci, 3, "the keyboard keeps its entry");
    assert_eq!(table.find(2, 4), Some(1));
    assert_eq!(table.find(2, 5), Some(1));
    assert_eq!(table.find(1, 3), Some(0));
    assert_eq!(table.find(3, 3), Some(2));
}

#[test]
fn find_requires_both_slot_and_endpoint() {
    let table = two_sticks();
    assert_eq!(table.find(1, 3), Some(0), "slot 1, bulk IN DCI 3");
    assert_eq!(table.find(2, 3), Some(1), "slot 2, bulk IN DCI 3");
    assert_eq!(table.find(2, 2), Some(1), "slot 2, bulk OUT DCI 2");
    assert_eq!(table.find(1, 2), Some(0));
    assert_eq!(table.find(1, 4), None, "neither device owns DCI 4");
    assert_eq!(table.find(0, 3), None, "slot 0 is no device");
    assert_eq!(table.find_slot(2), Some(1));
    assert_eq!(table.find_slot(3), None);
}

#[test]
fn a_second_stick_does_not_touch_the_first_ones_endpoints() {
    let table = two_sticks();
    let first = table.get(0).unwrap();
    let second = table.get(1).unwrap();
    assert_eq!(first.port, 2);
    assert_eq!(second.port, 3);
    assert_eq!(first.slot, 1);
    assert_eq!(second.slot, 2);
    assert_eq!(first.interface, 0);
    assert_eq!(second.interface, 1);
    assert!(table.attached(0) && table.attached(1));
}

#[test]
fn detaching_a_port_marks_only_that_device_gone() {
    let mut table = two_sticks();
    let removed = table.detach_port(2);
    assert_eq!(removed.as_slice(), &[0]);

    let gone = table.get(0).unwrap();
    assert!(!gone.attached);
    assert_eq!(gone.slot, 0);
    assert_eq!(gone.dci, 0);
    assert_eq!(gone.dci_out, 0);
    assert_eq!(gone.port, 2, "the entry still says which port it was on");
    assert_eq!(gone.kind, Kind::Storage);
    assert!(!table.attached(0));
    assert_eq!(table.slot(0), 0);
    assert_eq!(table.find(1, 3), None, "the gone stick owns no endpoint");
    assert_eq!(table.find_slot(1), None);

    assert!(table.attached(1), "the other stick keeps its slot and endpoints");
    assert_eq!(table.find(2, 3), Some(1));
    assert_eq!(table.detach_port(2).count, 0, "a second pull changes nothing");
}

#[test]
fn only_hid_devices_are_armed_and_after_the_scan() {
    let mut table = Table::new();
    let keyboard = table.claim(1).unwrap();
    let stick = table.claim(2).unwrap();
    let mouse = table.claim(3).unwrap();
    let unknown = table.claim(4).unwrap();
    table.set_slot(keyboard, 1);
    table.set_slot(stick, 2);
    table.set_slot(mouse, 3);
    table.set_slot(unknown, 4);
    table.set_interrupt(keyboard, 3);
    table.set_bulk(stick, 3, 2, 0x81, 0x02, 0);
    table.set_interrupt(mouse, 3);

    // While the scan is still running the kinds are pending, so nothing is on
    // the arm list yet: that is the class change, the keyboard is taken only
    // once every port has been probed.
    assert_eq!(table.to_arm().count, 0);

    table.set_kind(keyboard, Kind::Keyboard);
    table.set_kind(stick, Kind::Storage);
    table.set_kind(mouse, Kind::Mouse);
    let arm = table.to_arm();
    assert_eq!(
        arm.as_slice(),
        &[0, 2],
        "keyboard and mouse in scan order; the stick is never armed"
    );
    assert_eq!(NO_DEVICE, 0xFF);
    assert_eq!(MAX_DEVICES, 4);
    assert!(!Kind::Storage.arms_interrupt());
    assert!(Kind::Keyboard.arms_interrupt());
    assert!(Kind::Mouse.arms_interrupt());
    assert!(!Kind::Pending.arms_interrupt());
}

#[test]
fn release_gives_the_entry_back_for_the_next_device() {
    let mut table = Table::new();
    let first = table.claim(1).unwrap();
    table.set_kind(first, Kind::Storage);
    assert_eq!(table.first_of(Kind::Storage), Some(first));
    table.release(first);
    assert_eq!(table.first_of(Kind::Storage), None);
    assert!(table.get(first).is_none());
    assert_eq!(table.claim(2), Some(0), "a freed entry is claimed again");
}

#[test]
fn the_table_is_full_after_max_devices_claims() {
    let mut table = Table::new();
    let mut claimed = 0usize;
    while table.claim(1).is_some() {
        claimed += 1;
        assert!(claimed <= MAX_DEVICES);
    }
    assert_eq!(claimed, MAX_DEVICES);
}
