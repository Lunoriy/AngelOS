//! ANGEL USB BLOCK — what the storage layer asks a stick and how it reads.
//!
//! The wire format lives in `usb_msc.rs`; this file is the block device on top
//! of it. INQUIRY and READ CAPACITY(10) say what the stick is and how large it
//! is, and a read is a loop of READ(10) commands, each bounded by the
//! transport. Nothing here knows about rings, TRBs or the controller:
//! [`Transport`] is the one seam. `xhci.rs` implements it on hardware and
//! `tests/usb_storage.rs` implements it with a fake stick.
//!
//! Reading only. There is no write command in this file, so no caller can send
//! one.

use super::usb_msc::{self, Command, Error};

/// One sector of the block layer. A stick whose block length is not a whole
/// number of these is refused.
pub const SECTOR_BYTES: usize = 512;

/// The bytes-and-waits side of one stick, as the block layer sees it.
pub trait Transport {
    /// Run one SCSI command through the bulk-only transport. `out` is the data
    /// stage buffer of an IN command and has the expected byte count as its
    /// length; an OUT or no-data command gets an empty slice. The return value
    /// is how many data bytes the device moved.
    fn execute(&mut self, command: Command, out: &mut [u8]) -> Result<usize, Error>;

    /// Clear Feature(ENDPOINT_HALT) on both bulk endpoints and run the
    /// Bulk-Only Mass Storage Reset. Called after a stall.
    fn reset(&mut self) -> Result<(), Error>;

    /// False once the device left its port. A removed device is never waited
    /// on again, and every command fails with [`Error::Removed`].
    fn attached(&self) -> bool;
}

/// What a stick answered about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// Last addressable logical block, as READ CAPACITY(10) reported it.
    pub last_lba: u32,
    /// Logical block length. The block layer needs 512.
    pub block_bytes: u32,
    /// Whole 512-byte sectors on the medium.
    pub sectors: u64,
    pub removable: bool,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
}

impl Geometry {
    pub const EMPTY: Geometry = Geometry {
        last_lba: 0,
        block_bytes: 0,
        sectors: 0,
        removable: false,
        vendor: [0; 8],
        product: [0; 16],
        revision: [0; 4],
    };

    /// True when the block length is the 512 bytes the block layer addresses.
    pub const fn sector_ok(&self) -> bool {
        self.block_bytes == SECTOR_BYTES as u32
    }

    /// Size in MiB, rounded down, for the log and the shell lines.
    pub fn mib(&self) -> u64 {
        self.sectors * self.block_bytes as u64 / (1024 * 1024)
    }
}

fn short(expected: usize, moved: usize) -> Error {
    Error::ShortRead {
        expected: expected as u32,
        moved: moved as u32,
    }
}

/// One command through the transport. A stall is answered with the recovery
/// the bulk-only transport prescribes before the error goes back to the caller:
/// both halts are cleared and the transport is reset once, so the next command
/// starts from a clean device. A removed device is not reset; there is nothing
/// left to talk to.
fn run<T: Transport>(transport: &mut T, command: Command, out: &mut [u8]) -> Result<usize, Error> {
    if !transport.attached() {
        return Err(Error::Removed);
    }
    match transport.execute(command, out) {
        Err(Error::Stall) => {
            let _ = transport.reset();
            Err(Error::Stall)
        }
        other => other,
    }
}

/// Ask the stick what it is and how large it is: INQUIRY, then READ CAPACITY(10).
/// A reply that is shorter than the command asked for is a short read, never a
/// padded answer.
pub fn probe<T: Transport>(transport: &mut T) -> Result<Geometry, Error> {
    let mut inquiry_data = [0u8; usb_msc::INQUIRY_BYTES];
    let moved = run(
        transport,
        usb_msc::inquiry(usb_msc::INQUIRY_BYTES as u16),
        &mut inquiry_data,
    )?;
    if moved < usb_msc::INQUIRY_BYTES {
        return Err(short(usb_msc::INQUIRY_BYTES, moved));
    }
    let inquiry = usb_msc::parse_inquiry(&inquiry_data).ok_or(Error::Protocol)?;

    let mut capacity_data = [0u8; usb_msc::CAPACITY_BYTES];
    let moved = run(transport, usb_msc::read_capacity_10(), &mut capacity_data)?;
    if moved < usb_msc::CAPACITY_BYTES {
        return Err(short(usb_msc::CAPACITY_BYTES, moved));
    }
    let capacity = usb_msc::parse_capacity(&capacity_data).ok_or(Error::Protocol)?;
    let sectors =
        usb_msc::sector_count(capacity.last_lba, capacity.block_bytes).ok_or(Error::Range)?;

    Ok(Geometry {
        last_lba: capacity.last_lba,
        block_bytes: capacity.block_bytes,
        sectors,
        removable: inquiry.removable,
        vendor: inquiry.vendor,
        product: inquiry.product,
        revision: inquiry.revision,
    })
}

/// Read `blocks` whole blocks at `lba` into `out`. The transport carries at
/// most one 4096-byte data stage per command, so a longer request becomes
/// several READ(10) commands, each with its own deadline. Nothing is copied
/// into `out` for a command that failed, and a partial block never reaches the
/// caller as a success.
pub fn read<T: Transport>(
    transport: &mut T,
    geometry: &Geometry,
    lba: u64,
    blocks: u32,
    out: &mut [u8],
) -> Result<(), Error> {
    if blocks == 0 {
        return Ok(());
    }
    if geometry.block_bytes == 0 || geometry.block_bytes % SECTOR_BYTES as u32 != 0 {
        return Err(Error::Range);
    }
    let block_bytes = geometry.block_bytes as u64;
    if blocks as u64 * block_bytes > out.len() as u64 {
        return Err(Error::Range);
    }
    let end = lba.checked_add(blocks as u64).ok_or(Error::Range)?;
    if end > u32::MAX as u64 + 1 {
        return Err(Error::Range);
    }
    let per_command = (usb_msc::MAX_TRANSFER_BYTES as u64 / block_bytes).max(1) as u32;
    let mut done = 0u32;
    while done < blocks {
        let step = (blocks - done).min(per_command);
        let command =
            usb_msc::read_10((lba + done as u64) as u32, step as u16, geometry.block_bytes)?;
        let offset = done as usize * block_bytes as usize;
        let length = step as usize * block_bytes as usize;
        let moved = run(transport, command, &mut out[offset..offset + length])?;
        if moved < length {
            return Err(short(length, moved));
        }
        done += step;
    }
    Ok(())
}
