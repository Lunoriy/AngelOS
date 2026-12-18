//! Host-side unit test for USB block writes and cache flushes.
//!
//! `tests/usb_storage.rs` covers commands, reads and endpoint state. This test
//! adds the WRITE(10) and SYNCHRONIZE CACHE(10) paths in `kernel/src/usb_block.rs`
//! over a fake transport that records the payload and reports stalls, short
//! writes and removal.

#![allow(dead_code)]

#[path = "../kernel/src/usb_msc.rs"]
mod usb_msc;

#[path = "../kernel/src/usb_block.rs"]
mod usb_block;

use usb_block::{Geometry, Transport};
use usb_msc::{
    read_capacity_10, synchronize_cache_10, write_10, Command, Error,
};

fn be16(bytes: &[u8]) -> u16 {
    u16::from_be_bytes([bytes[0], bytes[1]])
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Fault {
    Stall,
    ShortData(usize),
    Failed,
}

struct FakeStick {
    blocks: u32,
    block_bytes: u32,
    attached: bool,
    resets: u32,
    executed: u32,
    writes: Vec<(u32, u16)>,
    written: Vec<(u32, Vec<u8>)>,
    flushes: u32,
    fault: Option<Fault>,
    fault_on: u8,
}

impl FakeStick {
    fn new(blocks: u32, block_bytes: u32) -> Self {
        Self {
            blocks,
            block_bytes,
            attached: true,
            resets: 0,
            executed: 0,
            writes: Vec::new(),
            written: Vec::new(),
            flushes: 0,
            fault: None,
            fault_on: 0,
        }
    }
}

fn inquiry_reply() -> Vec<u8> {
    let mut data = vec![0u8; 36];
    data[0] = 0x00;
    data[1] = 0x80;
    data[8..16].copy_from_slice(b"ANGEL   ");
    data[16..32].copy_from_slice(b"USB STICK 2.0   ");
    data[32..36].copy_from_slice(b"1.00");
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
            other => match opcode {
                0x12 => {
                    let data = inquiry_reply();
                    let fit = data.len().min(out.len());
                    let moved = match other {
                        Some(Fault::ShortData(bytes)) => bytes.min(fit),
                        _ => fit,
                    };
                    out[..moved].copy_from_slice(&data[..moved]);
                    Ok(moved)
                }
                0x25 => {
                    let mut data = vec![0u8; 8];
                    data[0..4].copy_from_slice(&(self.blocks - 1).to_be_bytes());
                    data[4..8].copy_from_slice(&self.block_bytes.to_be_bytes());
                    let fit = data.len().min(out.len());
                    let moved = match other {
                        Some(Fault::ShortData(bytes)) => bytes.min(fit),
                        _ => fit,
                    };
                    out[..moved].copy_from_slice(&data[..moved]);
                    Ok(moved)
                }
                0x2A => {
                    let lba = be32(&cb[2..6]);
                    let blocks = be16(&cb[7..9]) as u32;
                    let expected = blocks as usize * self.block_bytes as usize;
                    let fit = expected.min(out.len());
                    let moved = match other {
                        Some(Fault::ShortData(bytes)) => bytes.min(fit),
                        _ => fit,
                    };
                    if moved == expected {
                        self.writes.push((lba, blocks as u16));
                        self.written.push((lba, out[..moved].to_vec()));
                    }
                    Ok(moved)
                }
                0x35 => {
                    self.flushes += 1;
                    Ok(0)
                }
                _ => Err(Error::Io),
            },
        };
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
fn write_10_command_has_the_specification_layout() {
    let command = write_10(0x0102_0304, 0x0005, 512).expect("WRITE(10) accepts the request");
    assert_eq!(
        command.bytes(),
        &[0x2A, 0, 0x01, 0x02, 0x03, 0x04, 0, 0x00, 0x05, 0]
    );
    assert_eq!(command.data_bytes, 5 * 512);
    assert!(!command.in_data, "WRITE(10) data goes device-ward");
    assert_eq!(write_10(0, 0, 512), Err(Error::Range));
    assert_eq!(write_10(0, 1, 0), Err(Error::Range));
    assert_eq!(write_10(0, 2, 0x8000_0000), Err(Error::Range));
}

#[test]
fn synchronize_cache_10_carries_no_data() {
    let command = synchronize_cache_10();
    assert_eq!(command.bytes(), &[0x35, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(!command.in_data);
    assert_eq!(command.data_bytes, 0);
    let capacity = read_capacity_10();
    assert_eq!(capacity.data_bytes, 8);
}

#[test]
fn write_one_sector_sends_the_payload_in_write_10() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.writes.clear();
    stick.written.clear();

    let mut data = [0u8; 512];
    for (offset, byte) in data.iter_mut().enumerate() {
        *byte = (offset as u8).wrapping_mul(3).wrapping_add(7);
    }
    assert_eq!(usb_block::write(&mut stick, &geometry, 5, 1, &mut data), Ok(()));
    assert_eq!(stick.writes, vec![(5, 1)], "one WRITE(10) of one block");
    assert_eq!(stick.written, vec![(5, data.to_vec())]);
    assert_eq!(stick.flushes, 0, "a write does not flush implicitly");
}

#[test]
fn write_splits_a_long_request_into_page_sized_commands() {
    let mut stick = FakeStick::new(512, 512);
    let geometry = probed(&mut stick);

    let mut data = vec![0u8; 9 * 512];
    for (offset, byte) in data.iter_mut().enumerate() {
        *byte = (offset % 251) as u8;
    }
    assert_eq!(usb_block::write(&mut stick, &geometry, 100, 9, &mut data), Ok(()));
    assert_eq!(
        stick.writes,
        vec![(100, 8), (108, 1)],
        "eight blocks, then the one that is left"
    );
    assert_eq!(&stick.written[0].1[..], &data[..8 * 512]);
    assert_eq!(&stick.written[1].1[..], &data[8 * 512..]);
}

#[test]
fn write_refuses_requests_it_cannot_serve() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);

    let mut small = [0u8; 256];
    assert_eq!(
        usb_block::write(&mut stick, &geometry, 0, 1, &mut small),
        Err(Error::Range),
        "the buffer is smaller than one block"
    );
    let mut out = [0u8; 1024];
    assert_eq!(
        usb_block::write(&mut stick, &geometry, u32::MAX as u64, 2, &mut out),
        Err(Error::Range),
        "the last LBA would pass the WRITE(10) range"
    );
    assert_eq!(
        usb_block::write(&mut stick, &geometry, 0, 0, &mut []),
        Ok(()),
        "zero blocks is a successful write of nothing"
    );
    assert!(stick.writes.is_empty(), "none of these sent a command");

    let mut large = FakeStick::new(64, 4096);
    let large_geometry = probed(&mut large);
    let mut payload = vec![0u8; 4096];
    assert_eq!(
        usb_block::write(&mut large, &large_geometry, 0, 1, &mut payload),
        Err(Error::Range)
    );
}

#[test]
fn write_reports_a_short_data_stage() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.fault_on = 0x2A;
    stick.fault = Some(Fault::ShortData(400));

    let mut data = [0u8; 512];
    assert_eq!(
        usb_block::write(&mut stick, &geometry, 7, 1, &mut data),
        Err(Error::ShortRead {
            expected: 512,
            moved: 400
        })
    );
    assert!(stick.writes.is_empty(), "a short write is not a completed write");
    assert_eq!(stick.resets, 0, "a short reply is not a stall");
}

#[test]
fn write_stall_resets_the_transport_once_and_the_next_write_works() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.fault_on = 0x2A;
    stick.fault = Some(Fault::Stall);

    let mut data = [0u8; 512];
    assert_eq!(
        usb_block::write(&mut stick, &geometry, 3, 1, &mut data),
        Err(Error::Stall)
    );
    assert_eq!(
        stick.resets, 1,
        "a stall clears both halts and resets the transport once"
    );

    assert_eq!(usb_block::write(&mut stick, &geometry, 3, 1, &mut data), Ok(()));
    assert_eq!(stick.writes, vec![(3, 1)]);
    assert_eq!(stick.resets, 1, "the recovered device is not reset again");
}

#[test]
fn a_removed_stick_refuses_a_write_without_waiting() {
    let mut stick = FakeStick::new(64, 512);
    let geometry = probed(&mut stick);
    stick.attached = false;
    let before = stick.executed;

    let mut data = [0u8; 512];
    assert_eq!(
        usb_block::write(&mut stick, &geometry, 0, 1, &mut data),
        Err(Error::Removed)
    );
    assert_eq!(stick.executed, before);
    assert_eq!(stick.resets, 0);
}

#[test]
fn flush_sends_synchronize_cache_10() {
    let mut stick = FakeStick::new(64, 512);
    let _geometry = probed(&mut stick);
    let before = stick.executed;

    assert_eq!(usb_block::flush(&mut stick), Ok(()));
    assert_eq!(stick.flushes, 1);
    assert_eq!(stick.executed, before + 1, "one command, no data stage");
}

#[test]
fn flush_resets_after_a_stall_and_refuses_a_removed_stick() {
    let mut stick = FakeStick::new(64, 512);
    let _geometry = probed(&mut stick);
    stick.fault_on = 0x35;
    stick.fault = Some(Fault::Stall);

    assert_eq!(usb_block::flush(&mut stick), Err(Error::Stall));
    assert_eq!(stick.resets, 1);
    assert_eq!(usb_block::flush(&mut stick), Ok(()));
    assert_eq!(stick.flushes, 1, "the stalled flush did not complete");

    stick.attached = false;
    let before = stick.executed;
    assert_eq!(usb_block::flush(&mut stick), Err(Error::Removed));
    assert_eq!(stick.executed, before);
}
