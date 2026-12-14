//! ANGEL AHCI PRDT plan — one place that turns a byte length into descriptor
//! entries and a command-header length field.
//!
//! AHCI 1.3.1 §4.2.2 (Command Header): DW0 bits 4:0 are `CFL`, the Command FIS
//! Length in DWORDs, and DW0 bits 31:16 are `PRDTL`, the length of the
//! scatter/gather descriptor table *in entries*. DW1 bits 31:16 are `PRDBC`,
//! the byte count the HBA reports; they belong to the HBA, not to the driver.
//! `PRDTL` is a count of 16-byte entries, never a byte length.
//!
//! AHCI 1.3.1 §4.2.3 (Command Table): the table is one 4 KiB page — command FIS
//! at 0x00, ATAPI command at 0x40, reserved to 0x80, and the Physical Region
//! Descriptor Table at 0x80. Each PRD is 4 DWORDs: DBA (64-bit), reserved, and
//! DW3 with a zero-based 22-bit `DBC` plus the interrupt bit. One entry moves at
//! most 4 MiB and must not describe a region that crosses a 4 MiB boundary.
//!
//! This module is pure arithmetic: no MMIO, no `unsafe`, no kernel calls. The
//! driver and the host unit test (`tests/ahci_prdt.rs`) call the same functions,
//! so the plan the test checks is the plan the driver programs.
//!
//! Every rejection increments a counter. The driver logs those counters, so a
//! refused command is visible in the serial log instead of silent.

use core::sync::atomic::{AtomicU64, Ordering};

/// Bytes in one ATA sector: the unit of the public block interface.
pub const SECTOR_BYTES: usize = 512;
/// The command table is one page.
pub const CMD_TABLE_BYTES: usize = 4096;
/// PRDT start offset inside the command table (AHCI 1.3.1 §4.2.3).
pub const PRDT_OFFSET: usize = 0x80;
/// One PRD entry is 4 DWORDs.
pub const PRD_ENTRY_BYTES: usize = 16;
/// Entries that fit between 0x80 and the end of the command-table page.
pub const MAX_ENTRIES: usize = (CMD_TABLE_BYTES - PRDT_OFFSET) / PRD_ENTRY_BYTES;
/// Eight-byte DBC is 22 bits and zero-based: one entry moves 1..=4 MiB.
pub const PRD_MAX_BYTES: u32 = 1 << 22;
/// A PRD entry must not describe a region that crosses this boundary.
pub const PRD_BOUNDARY: u64 = 1 << 22;
/// The DMA pool hands out single pages, so one PRD never covers more than this.
pub const DMA_PAGE_BYTES: usize = 4096;
/// The FIS carries a 16-bit sector count; 0 would mean 65,536 sectors, a length
/// this driver never asks for, so 65,535 is the ceiling.
pub const MAX_SECTORS: usize = u16::MAX as usize;
/// Largest transfer one command can describe with this table layout.
pub const MAX_PLAN_BYTES: usize = MAX_ENTRIES * DMA_PAGE_BYTES;

/// Why a length, an address or a descriptor count was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// A zero-length DMA command is always a caller bug.
    ZeroLength,
    /// Only whole 512-byte sectors are transferred.
    LengthNotSectorMultiple,
    /// The requested length is larger than the buffer the caller owns.
    Overlong,
    /// The data address is not sector aligned.
    UnalignedAddress,
    /// The address plus the length wraps the 64-bit space.
    AddressOverflow,
    /// The length needs more entries than the command table holds.
    TooManyEntries,
    /// The sector count does not fit the FIS count field.
    BadSectorCount,
    /// The PRDTL field of the command header does not match the plan.
    PrdtlMismatch,
}

impl PlanError {
    const fn index(self) -> usize {
        match self {
            Self::ZeroLength => 0,
            Self::LengthNotSectorMultiple => 1,
            Self::Overlong => 2,
            Self::UnalignedAddress => 3,
            Self::AddressOverflow => 4,
            Self::TooManyEntries => 5,
            Self::BadSectorCount => 6,
            Self::PrdtlMismatch => 7,
        }
    }

    /// Short English text for the serial log.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ZeroLength => "zero length",
            Self::LengthNotSectorMultiple => "length is not a sector multiple",
            Self::Overlong => "length exceeds the buffer",
            Self::UnalignedAddress => "address is not sector aligned",
            Self::AddressOverflow => "address plus length overflows",
            Self::TooManyEntries => "too many PRD entries",
            Self::BadSectorCount => "sector count does not fit the FIS",
            Self::PrdtlMismatch => "PRDTL does not match the PRD plan",
        }
    }
}

const ERROR_KINDS: usize = 8;

static REJECTS: [AtomicU64; ERROR_KINDS] = [const { AtomicU64::new(0) }; ERROR_KINDS];

fn reject(error: PlanError) -> PlanError {
    REJECTS[error.index()].fetch_add(1, Ordering::Relaxed);
    error
}

/// Counters for refused plans, one per [`PlanError`] kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejects {
    pub total: u64,
    pub zero_length: u64,
    pub not_sector_multiple: u64,
    pub overlong: u64,
    pub unaligned: u64,
    pub address_overflow: u64,
    pub too_many_entries: u64,
    pub bad_sector_count: u64,
    pub prdtl_mismatch: u64,
}

/// One physical region descriptor as the driver must program it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    pub address: u64,
    pub bytes: u32,
}

impl Entry {
    pub const ZERO: Self = Self {
        address: 0,
        bytes: 0,
    };

    /// Zero-based byte count for PRD DW3 bits 21:0.
    pub fn dbc(self) -> u32 {
        self.bytes - 1
    }

    /// First address after the region.
    pub fn end(self) -> u64 {
        self.address + self.bytes as u64
    }
}

/// Summary of a validated plan; the entries themselves live in the caller's
/// slice so the driver never needs a large stack object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub count: usize,
    pub bytes: usize,
    pub sectors: u16,
}

impl Plan {
/// Value for command-header DW0 bits 31:16.
    pub fn prdtl(self) -> u16 {
        self.count as u16
    }

    /// Value for the 16-bit sector count of the H2D Register FIS.
    pub fn sector_count(self) -> u16 {
        self.sectors
    }
}

/// Convert a sector count to the FIS count field, refusing a value that the
/// 16-bit field cannot carry.
pub fn fis_sector_count(sectors: usize) -> Result<u16, PlanError> {
    if sectors == 0 || sectors > MAX_SECTORS {
        return Err(reject(PlanError::BadSectorCount));
    }
    Ok(sectors as u16)
}

/// Build the PRD entries for `bytes` bytes at `address`.
///
/// `buffer_bytes` is the size of the memory the caller really owns. A request
/// above it is refused with [`PlanError::Overlong`] before anything is written,
/// which is the check that keeps a long length off the wire.
pub fn build(
    address: u64,
    bytes: usize,
    buffer_bytes: usize,
    entries: &mut [Entry],
) -> Result<Plan, PlanError> {
    if bytes == 0 {
        return Err(reject(PlanError::ZeroLength));
    }
    if bytes % SECTOR_BYTES != 0 {
        return Err(reject(PlanError::LengthNotSectorMultiple));
    }
    if bytes > buffer_bytes {
        return Err(reject(PlanError::Overlong));
    }
    if address % SECTOR_BYTES as u64 != 0 {
        return Err(reject(PlanError::UnalignedAddress));
    }
    let sectors = bytes / SECTOR_BYTES;
    if sectors > MAX_SECTORS {
        return Err(reject(PlanError::BadSectorCount));
    }
    if address.checked_add(bytes as u64).is_none() {
        return Err(reject(PlanError::AddressOverflow));
    }

    let mut plan = Plan {
        count: 0,
        bytes,
        sectors: sectors as u16,
    };
    let mut left = bytes;
    let mut at = address;
    while left > 0 {
        if plan.count == MAX_ENTRIES || plan.count == entries.len() {
            return Err(reject(PlanError::TooManyEntries));
        }
        // One entry covers at most one DMA page and never crosses a 4 MiB
        // boundary, so the descriptor stays inside memory the caller owns.
        let to_boundary = PRD_BOUNDARY - (at % PRD_BOUNDARY);
        let chunk = (left as u64)
            .min(DMA_PAGE_BYTES as u64)
            .min(to_boundary)
            .min(PRD_MAX_BYTES as u64) as u32;
        if chunk == 0 || chunk % SECTOR_BYTES as u32 != 0 {
            // Unreachable: the page and boundary limits are sector multiples.
            return Err(reject(PlanError::LengthNotSectorMultiple));
        }
        entries[plan.count] = Entry {
            address: at,
            bytes: chunk,
        };
        plan.count += 1;
        at += chunk as u64;
        left -= chunk as usize;
    }
    Ok(plan)
}

/// Check the PRDTL field the driver is about to program into command-header
/// DW0 bits 31:16.
///
/// This is the guard for the defect this module exists for: the old driver
/// stored `512` (a byte count) in DW1, so an HBA was told to walk 512 entries of
/// a one-entry table. A PRDTL of 512 is refused here, and so is a PRDTL that
/// disagrees with the plan in any other way.
pub fn check_prdtl(plan: Plan, prdtl: u16) -> Result<(), PlanError> {
    if plan.count == 0 || prdtl as usize != plan.count || prdtl as usize > MAX_ENTRIES {
        return Err(reject(PlanError::PrdtlMismatch));
    }
    if plan.bytes == 0 || plan.bytes / SECTOR_BYTES != plan.sectors as usize {
        return Err(reject(PlanError::PrdtlMismatch));
    }
    Ok(())
}

/// Read the counters without clearing them.
pub fn rejects() -> Rejects {
    let mut values = [0u64; ERROR_KINDS];
    let mut index = 0;
    while index < ERROR_KINDS {
        values[index] = REJECTS[index].load(Ordering::Relaxed);
        index += 1;
    }
    let total = values.iter().sum();
    Rejects {
        total,
        zero_length: values[0],
        not_sector_multiple: values[1],
        overlong: values[2],
        unaligned: values[3],
        address_overflow: values[4],
        too_many_entries: values[5],
        bad_sector_count: values[6],
        prdtl_mismatch: values[7],
    }
}

/// Number of refused plans since boot.
pub fn rejected() -> u64 {
    rejects().total
}
