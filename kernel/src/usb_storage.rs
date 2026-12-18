//! ANGEL USB STORAGE — the block sink in front of the xHCI bulk-only transport.
//!
//! `xhci.rs` finds the sticks and owns their rings; this module is what the
//! block layer, the mount and the shell ask: the geometry of the stick, whether
//! it is still attached, and 512-byte sector I/O. A stick that left its port
//! says so: its record keeps the state "gone", the error names the removal, and
//! every I/O request returns false.

use super::usb_endpoints::MAX_DEVICES;
use super::{storage, storages, StorageInfo};

pub const SECTOR_BYTES: usize = 512;

/// What the block layer and the shell can say about one stick.
#[derive(Clone, Copy)]
pub struct Info {
    pub present: bool,
    /// True while the stick is still in its port and answers commands.
    pub ready: bool,
    /// Whole 512-byte sectors on the medium, from READ CAPACITY(10).
    pub sectors: u64,
    /// Logical block length the device reported.
    pub block_bytes: u32,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
    pub lun: u8,
    pub max_lun: u8,
    pub slot: u8,
    pub port: u8,
    pub state: &'static str,
    pub error: &'static str,
}

impl Info {
    const ABSENT: Info = Info {
        present: false,
        ready: false,
        sectors: 0,
        block_bytes: 0,
        vendor: [0; 8],
        product: [0; 16],
        revision: [0; 4],
        lun: 0,
        max_lun: 0,
        slot: 0,
        port: 0,
        state: "absent",
        error: "no USB mass storage device",
    };
}

fn convert(record: StorageInfo) -> Info {
    Info {
        present: record.present,
        ready: record.ready,
        sectors: record.sectors,
        block_bytes: record.block_bytes,
        vendor: record.vendor,
        product: record.product,
        revision: record.revision,
        lun: record.lun,
        max_lun: record.max_lun,
        slot: record.slot,
        port: record.port,
        state: record.state,
        error: record.error,
    }
}

/// The boot summary line, called at the end of `xhci::init`. A machine without
/// a stick gets one line and nothing else; a stick that was found already
/// printed its geometry in the `[ xhci ] storage` line.
pub fn init() {
    if storage().is_none() {
        kprintln!("[ usb ] storage     no USB mass storage device found (no mass-storage interface on any root port)");
    }
}

/// The stick the block layer uses: the first one that is still ready,
/// otherwise the first one that was found, so the caller can show why it is not
/// readable.
pub fn info() -> Info {
    match storage() {
        Some(record) => convert(record),
        None => Info::ABSENT,
    }
}

/// Every stick the controller found, by device index, for the `usb` command.
pub fn all() -> [Info; MAX_DEVICES] {
    let records = storages();
    let mut out = [Info::ABSENT; MAX_DEVICES];
    let mut index = 0usize;
    while index < MAX_DEVICES {
        out[index] = convert(records[index]);
        index += 1;
    }
    out
}

/// True when a stick is present and still answers.
pub fn present() -> bool {
    matches!(storage(), Some(record) if record.present && record.ready)
}

/// True when a stick was found and later left its port.
pub fn gone() -> bool {
    matches!(storage(), Some(record) if record.present && record.state == "gone")
}

/// Read one 512-byte sector. The transport has no partial read, so a device
/// with another block length is refused rather than guessed at.
pub fn read_sector(lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool {
    let info = info();
    if !info.ready || info.block_bytes != SECTOR_BYTES as u32 {
        return false;
    }
    super::storage_read(lba, 1, out).is_ok()
}

/// Read `blocks` consecutive sectors into `out`. The transport splits the
/// request into page-sized commands; each one has its own deadline.
pub fn read_blocks(lba: u64, blocks: u32, out: &mut [u8]) -> bool {
    let info = info();
    if !info.ready || info.block_bytes != SECTOR_BYTES as u32 {
        return false;
    }
    super::storage_read(lba, blocks, out).is_ok()
}

/// Write one 512-byte sector through the bulk-only WRITE(10) path.
pub fn write_sector(lba: u64, input: &[u8; SECTOR_BYTES]) -> bool {
    let info = info();
    if !info.ready || info.block_bytes != SECTOR_BYTES as u32 {
        return false;
    }
    let mut data = *input;
    super::storage_write(lba, 1, &mut data).is_ok()
}

/// Synchronize the stick's cache after writes.
pub fn flush_cache() -> bool {
    let info = info();
    info.ready && info.block_bytes == SECTOR_BYTES as u32 && super::storage_flush().is_ok()
}

/// Size in MiB, rounded down, for the shell line.
pub fn mib() -> u64 {
    let info = info();
    info.sectors * info.block_bytes as u64 / (1024 * 1024)
}
