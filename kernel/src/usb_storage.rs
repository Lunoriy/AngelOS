//! ANGEL USB STORAGE — the block sink over the bulk-only transport.
//!
//! `kernel/src/xhci.rs` finds the mass-storage interface, runs the transport and
//! reads whole blocks. This module is the small layer the rest of the kernel
//! talks to: it publishes the boot result, answers the block layer's queries and
//! turns one 512-byte sector into the whole-block read the transport supports.
//!
//! Reading is the whole surface. There is no write path here, and
//! `block::write` refuses `block::Device::Usb` by name.

use crate::xhci;

pub const SECTOR_BYTES: usize = 512;
/// The largest read one transport command carries (one 4096-byte page).
pub const MAX_BLOCKS: u32 = 8;

#[derive(Clone, Copy)]
pub struct Info {
    pub present: bool,
    /// Whole 512-byte sectors on the medium, from READ CAPACITY.
    pub sectors: u64,
    /// Logical block length the device reported.
    pub block_bytes: u32,
    pub vendor: [u8; 8],
    pub product: [u8; 16],
    pub revision: [u8; 4],
    pub lun: u8,
    pub max_lun: u8,
    pub slot: u8,
    pub error: &'static str,
}

impl Info {
    const ABSENT: Info = Info {
        present: false,
        sectors: 0,
        block_bytes: 0,
        vendor: [0; 8],
        product: [0; 16],
        revision: [0; 4],
        lun: 0,
        max_lun: 0,
        slot: 0,
        error: "no USB mass storage device",
    };
}

static mut INFO: Info = Info::ABSENT;

/// Publish the transport result once. A machine without a stick keeps booting:
/// this costs one log line and nothing else. A stick that was found already
/// printed its geometry in the xHCI log, so this stays silent then.
pub fn init() -> Info {
    let storage = xhci::storage();
    let info = if storage.present {
        Info {
            present: true,
            sectors: storage.sectors,
            block_bytes: storage.block_bytes,
            vendor: storage.vendor,
            product: storage.product,
            revision: storage.revision,
            lun: storage.lun,
            max_lun: storage.max_lun,
            slot: storage.slot,
            error: storage.error,
        }
    } else {
        Info {
            error: storage.error,
            ..Info::ABSENT
        }
    };
    // SAFETY: written once on the boot path, before the shell starts.
    unsafe {
        INFO = info;
    }
    if !info.present {
        kprintln!(
            "[ usb ] storage     no USB mass storage device found ({})",
            info.error
        );
    }
    info
}

pub fn info() -> Info {
    // SAFETY: written once during boot, then copied out for diagnostics.
    unsafe { INFO }
}

/// True when a stick was found and its geometry is known.
pub fn present() -> bool {
    unsafe { INFO.present }
}

/// Read one 512-byte sector. The transport has no partial read, so a device
/// with a larger block length is refused rather than guessed at.
pub fn read_sector(lba: u64, out: &mut [u8; SECTOR_BYTES]) -> bool {
    let info = info();
    if !info.present || info.block_bytes != SECTOR_BYTES as u32 {
        return false;
    }
    xhci::storage_read(lba, 1, out).is_ok()
}

/// Read `blocks` consecutive sectors into `out`. The transport splits the
/// request into page-sized commands; each one has its own deadline.
pub fn read_blocks(lba: u64, blocks: u32, out: &mut [u8]) -> bool {
    let info = info();
    if !info.present || info.block_bytes != SECTOR_BYTES as u32 {
        return false;
    }
    xhci::storage_read(lba, blocks, out).is_ok()
}

/// Size in MiB, rounded down, for the shell line.
pub fn mib() -> u64 {
    let info = info();
    info.sectors * info.block_bytes as u64 / (1024 * 1024)
}
