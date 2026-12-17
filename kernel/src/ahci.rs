//! ANGEL STORAGE — minimal AHCI path (M4.2/M4.4).
//!
//! Finds the AHCI controller through the PCIe ECAM scan, maps its ABAR, selects
//! one SATA disk port and issues `READ DMA EXT` (0x25), `WRITE DMA EXT` (0x35)
//! and `FLUSH CACHE EXT` (0xEA) commands of one to eight 512-byte sectors. DMA
//! uses identity-mapped, page-aligned kernel BSS buffers; the command list, FIS
//! and command table are zeroed before each use.
//!
//! Every programmed length comes from [`prdt`]: the sector count of the H2D
//! Register FIS, the PRDTL entry count of the command header and the zero-based
//! DBC of each descriptor. A length is refused before it reaches the controller
//! when it is larger than the buffer the driver owns, and every refusal is
//! counted and logged, so a bad length can never fail silently.
//!
//! This is a verified sector source for the GPT parser and the persistent
//! metadata store, not a general block layer and not a filesystem. There is no
//! hot-plug, NCQ, error recovery or asynchronous completion path.

use core::ptr;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::{apic, dma, interrupts, irq, paging, pci, smp};

// The PRDT plan is pure arithmetic and is also compiled by the host unit test
// in tests/ahci_prdt.rs, so the test checks the code the driver really uses.
#[path = "ahci_prdt.rs"]
mod prdt;

const HBA_CAP: u64 = 0x00;
const HBA_GHC: u64 = 0x04;
const HBA_PI: u64 = 0x0C;
const HBA_VS: u64 = 0x10;
const PORT_BASE: u64 = 0x100;
const PORT_STRIDE: u64 = 0x80;

const PX_CLB: u64 = 0x00;
const PX_CLBU: u64 = 0x04;
const PX_FB: u64 = 0x08;
const PX_FBU: u64 = 0x0C;
const PX_IS: u64 = 0x10;
const PX_IE: u64 = 0x14;
const PX_CMD: u64 = 0x18;
const PX_TFD: u64 = 0x20;
const PX_SIG: u64 = 0x24;
const PX_SSTS: u64 = 0x28;
const PX_SERR: u64 = 0x30;
const PX_CI: u64 = 0x38;

const CMD_ST: u32 = 1 << 0;
const CMD_FRE: u32 = 1 << 4;
const GHC_IE: u32 = 1 << 1;
// Command header DW0: CFL is bits 4:0 (DWORDs of FIS), W is bit 6, C is bit 10.
// Bits 15:12 are PMP and stay zero: this port has no port multiplier. There is
// no per-command interrupt bit in the header; completion interrupts come from
// PxIE plus the I bit of the last PRD entry.
const CMD_CFL_DWORDS: u32 = 5;
const CMD_ATAPI: u32 = 1 << 5;
const CMD_WRITE: u32 = 1 << 6;
const CMD_CLEAR_BUSY: u32 = 1 << 10;
const CMD_TABLE_ACMD: u64 = 0x40;
const PORT_IE_DHRS: u32 = 1 << 0;
const PORT_IE_DPS: u32 = 1 << 5;
const PORT_IE_TFES: u32 = 1 << 30;
const PRD_INTERRUPT: u32 = 1 << 31;
const TFD_BSY: u32 = 1 << 7;
const TFD_DRQ: u32 = 1 << 3;
const TFD_ERR: u32 = 1 << 0;
const IS_TFES: u32 = 1 << 30;
// PxIS bit 0 is DHRS (D2H Register FIS received), a normal completion flag.
// Errors are reported through TFES and the task-file ERR bit, not bit 0.
const SATA_SIG_ATA: u32 = 0x0000_0101;
const SATA_SIG_ATAPI: u32 = 0xEB14_0101;

const WAIT_SPINS: usize = 20_000_000;

/// Command slot 0 is the only slot this driver uses.
const COMMAND_SLOT: u32 = 1;
/// The 48-bit LBA field of the H2D Register FIS.
const MAX_LBA: u64 = 0x0000_FFFF_FFFF_FFFF;
/// A sector count of one DMA page never needs more than one PRD; two entries
/// leave room for a plan that is split at a 4 MiB boundary.
const PRD_ENTRIES_PER_TRANSFER: usize = 2;
/// Written into the first word of a read buffer before DMA, so a controller
/// that never touched memory is visible in the capture below.
const DMA_SENTINEL: u32 = 0xA5A5_A5A5;

/// DMA path counters. `refused` counts every command the driver rejected before
/// submission, `failed` counts commands that started and did not complete.
static TRANSFERS: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static FAILED: AtomicU64 = AtomicU64::new(0);
static LAST_PRDTL: AtomicU32 = AtomicU32::new(0);
static LAST_PRDBC: AtomicU32 = AtomicU32::new(0);
static LAST_TFD: AtomicU32 = AtomicU32::new(0);

#[repr(align(4096))]
struct DmaPage([u8; 4096]);

static mut CMD_LIST: DmaPage = DmaPage([0; 4096]);
static mut FIS: DmaPage = DmaPage([0; 4096]);
static mut TABLE: DmaPage = DmaPage([0; 4096]);
static mut INFO: Info = Info::EMPTY;
static mut INFO_DEBUG: (u64, u64, u32, u32) = (0, 0, 0, 0);
static IRQ_BAR: AtomicU64 = AtomicU64::new(0);
static IRQ_PORT: AtomicU8 = AtomicU8::new(0xFF);
static IRQ_COUNT: AtomicU64 = AtomicU64::new(0);
static IRQ_STATUS: AtomicU32 = AtomicU32::new(0);
static IRQ_CPU: AtomicUsize = AtomicUsize::new(usize::MAX);
static IRQ_APIC: AtomicU32 = AtomicU32::new(0xFF);

#[derive(Clone, Copy)]
pub struct Info {
    pub found: bool,
    pub bar: u64,
    pub version: u32,
    pub implemented_ports: u32,
    pub port: u8,
    pub signature: u32,
    pub atapi: bool,
    pub ssts: u32,
    pub tfd: u32,
    pub sector_read: bool,
    pub signature_word: u16,
    pub first_bytes: [u8; 8],
    pub last_is: u32,
    pub last_tfd: u32,
    pub last_serr: u32,
    pub last_ci: u32,
    pub last_cmd: u32,
    pub last_clb: u32,
    pub last_fb: u32,
    pub last_sact: u32,
    pub last_prdbc: u32,
    pub cmd_dw0: u32,
    pub cmd_dw1: u32,
    pub cmd_ctba_low: u32,
    pub cmd_ctba_high: u32,
    pub data_address: u64,
    pub data_phys: u64,
    pub data_word: u32,
    pub data_touched: bool,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        found: false,
        bar: 0,
        version: 0,
        implemented_ports: 0,
        port: 0xff,
        signature: 0,
        atapi: false,
        ssts: 0,
        tfd: 0,
        sector_read: false,
        signature_word: 0,
        first_bytes: [0; 8],
        last_is: 0,
        last_tfd: 0,
        last_serr: 0,
        last_ci: 0,
        last_cmd: 0,
        last_clb: 0,
        last_fb: 0,
        last_sact: 0,
        last_prdbc: 0,
        cmd_dw0: 0,
        cmd_dw1: 0,
        cmd_ctba_low: 0,
        cmd_ctba_high: 0,
        data_address: 0,
        data_phys: 0,
        data_word: 0,
        data_touched: false,
        error: "not initialised",
    };
}

pub fn info() -> Info {
    unsafe { INFO }
}

fn mmio_read32(base: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((base + offset) as *const u32) }
}

fn mmio_write32(base: u64, offset: u64, value: u32) {
    unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
}

fn port_offset(port: u8) -> u64 {
    PORT_BASE + (port as u64) * PORT_STRIDE
}

fn wait_port_ready(base: u64, port: u8) -> bool {
    for _ in 0..WAIT_SPINS {
        let tfd = mmio_read32(base, port_offset(port) + PX_TFD);
        if tfd & (TFD_BSY | TFD_DRQ) == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn stop_port(base: u64, port: u8) -> bool {
    let reg = port_offset(port) + PX_CMD;
    let mut command = mmio_read32(base, reg);
    command &= !(CMD_ST | CMD_FRE);
    mmio_write32(base, reg, command);
    for _ in 0..WAIT_SPINS {
        command = mmio_read32(base, reg);
        if command & (CMD_ST | CMD_FRE) == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn start_port(base: u64, port: u8, cmd_phys: u64, fis_phys: u64) -> bool {
    let reg = port_offset(port) + PX_CMD;
    if !stop_port(base, port) {
        return false;
    }
    mmio_write32(base, port_offset(port) + PX_CLB, cmd_phys as u32);
    mmio_write32(base, port_offset(port) + PX_CLBU, (cmd_phys >> 32) as u32);
    mmio_write32(base, port_offset(port) + PX_FB, fis_phys as u32);
    mmio_write32(base, port_offset(port) + PX_FBU, (fis_phys >> 32) as u32);
    mmio_write32(base, port_offset(port) + PX_IE, 0);
    mmio_write32(base, port_offset(port) + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, port_offset(port) + PX_SERR, 0xFFFF_FFFF);

    let mut command = mmio_read32(base, reg);
    command |= CMD_FRE;
    mmio_write32(base, reg, command);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, reg) & CMD_FRE != 0 {
            break;
        }
        core::hint::spin_loop();
    }
    command = mmio_read32(base, reg);
    command |= CMD_ST;
    mmio_write32(base, reg, command);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, reg) & CMD_ST != 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn clear_page(address: u64) {
    unsafe { ptr::write_bytes(address as *mut u8, 0, 4096) }
}

/// Why a DMA command did not run or did not complete.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TransferError {
    /// The LBA does not fit the 48-bit FIS field.
    BadLba,
    /// The requested range is outside the capacity that IDENTIFY reported.
    OutOfRange {
        lba: u64,
        count: u64,
        capacity: u64,
    },
    /// A length, an address or a descriptor count failed the plan checks.
    Plan(prdt::PlanError),
    /// The port was busy, or the task file reported an error before submission.
    NotReady,
    /// All DMA pages are leased.
    DmaUnavailable,
    /// The port reported TFES or the task-file ERR bit.
    Port,
    /// PxCI never cleared.
    Timeout,
    /// PRDBC reports more bytes than the driver programmed.
    Overrun(u32),
}

impl TransferError {
    /// Short English text for the serial log.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BadLba => "LBA does not fit the 48-bit FIS field",
            Self::OutOfRange { .. } => "LBA range is outside the disk capacity",
            Self::Plan(error) => error.as_str(),
            Self::NotReady => "port busy or task file error",
            Self::DmaUnavailable => "no free DMA page",
            Self::Port => "port reported TFES or task-file error",
            Self::Timeout => "command never completed",
            Self::Overrun(_) => "PRDBC exceeds the programmed length",
        }
    }
}

/// Snapshot of the DMA path counters.
#[derive(Clone, Copy)]
pub struct TransferStats {
    /// Commands the controller completed.
    pub transfers: u64,
    /// Commands refused before submission, whatever the reason.
    pub refused: u64,
    /// Commands that started and did not complete.
    pub failed: u64,
    /// Refusals that came from the PRDT plan itself.
    pub plan_refused: u64,
    /// PRDTL of the last completed command.
    pub last_prdtl: u32,
    /// PRDBC of the last completed command.
    pub last_prdbc: u32,
    /// Task-file data of the last completed command.
    pub last_tfd: u32,
}

/// Read the DMA path counters without clearing them.
pub fn transfer_stats() -> TransferStats {
    TransferStats {
        transfers: TRANSFERS.load(Ordering::Relaxed),
        refused: REFUSED.load(Ordering::Relaxed),
        failed: FAILED.load(Ordering::Relaxed),
        plan_refused: prdt::rejected(),
        last_prdtl: LAST_PRDTL.load(Ordering::Relaxed),
        last_prdbc: LAST_PRDBC.load(Ordering::Relaxed),
        last_tfd: LAST_TFD.load(Ordering::Relaxed),
    }
}

/// Count a refused command and write one serial line, so no bad length or bad
/// address is dropped without a trace.
fn refuse(error: TransferError) -> TransferError {
    let refused = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
    crate::kprintln!(
        "[ahci] refused     {} | refused {} | plan rejects {}",
        error.as_str(),
        refused,
        prdt::rejected()
    );
    error
}

/// Program one DMA command and poll for completion: command header, H2D
/// Register FIS and PRDT are all filled from one validated plan.
///
/// `bytes` is the length the caller wants and `buffer` is the memory the driver
/// really owns, so every programmed length is bounded by that buffer before it
/// reaches the controller.
fn transfer(
    base: u64,
    port: u8,
    lba: u64,
    buffer: &mut dma::Buffer,
    bytes: usize,
    write: bool,
    interrupt: bool,
    command: u8,
) -> Result<u32, TransferError> {
    if lba > MAX_LBA {
        return Err(refuse(TransferError::BadLba));
    }
    if bytes == 0 || bytes > dma::PAGE_BYTES {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    let mut entries = [prdt::Entry::ZERO; PRD_ENTRIES_PER_TRANSFER];
    let plan = match prdt::build(buffer.address(), bytes, dma::PAGE_BYTES, &mut entries) {
        Ok(plan) => plan,
        Err(error) => return Err(refuse(TransferError::Plan(error))),
    };
    let prdtl = plan.prdtl();
    if let Err(error) = prdt::check_prdtl(plan, prdtl) {
        return Err(refuse(TransferError::Plan(error)));
    }
    // The plan above is the only source of programmed lengths.
    debug_assert_eq!(plan.bytes, bytes);
    debug_assert!(bytes <= dma::PAGE_BYTES);
    debug_assert!(plan.count <= PRD_ENTRIES_PER_TRANSFER);
    debug_assert!(prdt::PRDT_OFFSET + plan.count * prdt::PRD_ENTRY_BYTES <= prdt::CMD_TABLE_BYTES);

    if !wait_port_ready(base, port) {
        LAST_TFD.store(mmio_read32(base, port_offset(port) + PX_TFD), Ordering::Relaxed);
        return Err(refuse(TransferError::NotReady));
    }
    let pbase = port_offset(port);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let table = page_address(ptr::addr_of!(TABLE));
    clear_page(cmd);
    clear_page(page_address(ptr::addr_of!(FIS)));
    clear_page(table);
    mmio_write32(base, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, pbase + PX_SERR, 0xFFFF_FFFF);

    // Command header DW0: CFL 5 DWORDs for the 20-byte H2D Register FIS, C set
    // so BSY clears on R_OK, W for a device write, PMP zero.
    // DW0 bits 31:16 carry PRDTL: a count of 16-byte entries, never a byte count.
    // DW1 is PRDBC and belongs to the HBA: zeroed here, read back on completion.
    let flags = CMD_CFL_DWORDS | CMD_CLEAR_BUSY | if write { CMD_WRITE } else { 0 };
    // SAFETY: `cmd` is the page-aligned command list in BSS; its first 32 bytes
    // are the slot-0 command header, and only 16 bytes are written here.
    unsafe {
        ptr::write_volatile(cmd as *mut u32, flags | ((prdtl as u32) << 16));
        ptr::write_volatile((cmd + 4) as *mut u32, 0);
        ptr::write_volatile((cmd + 8) as *mut u32, table as u32);
        ptr::write_volatile((cmd + 12) as *mut u32, (table >> 32) as u32);
    }

    // H2D Register FIS for READ (0x25) or WRITE (0x35) DMA EXT, 48-bit LBA.
    // The transfer length lives in both Features and Count, 16 bits each.
    let sector_count = plan.sector_count();
    let count_low = sector_count as u8;
    let count_high = (sector_count >> 8) as u8;
    // SAFETY: `table` is a page-aligned 4096-byte BSS page that was zeroed
    // above; the FIS occupies bytes 0..20 of it.
    unsafe {
        ptr::write_volatile((table + 0) as *mut u8, 0x27);
        ptr::write_volatile((table + 1) as *mut u8, 0x80);
        ptr::write_volatile((table + 2) as *mut u8, command);
        // IDENTIFY DEVICE has no sector count; leave Features at zero.
        ptr::write_volatile(
            (table + 3) as *mut u8,
            if command == 0xEC { 0 } else { count_low },
        );
        ptr::write_volatile((table + 4) as *mut u8, lba as u8);
        ptr::write_volatile((table + 5) as *mut u8, (lba >> 8) as u8);
        ptr::write_volatile((table + 6) as *mut u8, (lba >> 16) as u8);
        ptr::write_volatile((table + 7) as *mut u8, 0x40);
        ptr::write_volatile((table + 8) as *mut u8, (lba >> 24) as u8);
        ptr::write_volatile((table + 9) as *mut u8, (lba >> 32) as u8);
        ptr::write_volatile((table + 10) as *mut u8, (lba >> 40) as u8);
        ptr::write_volatile((table + 11) as *mut u8, count_high);
        ptr::write_volatile((table + 12) as *mut u8, count_low);
        ptr::write_volatile((table + 13) as *mut u8, count_high);
        ptr::write_volatile((table + 14) as *mut u8, 0);
        ptr::write_volatile((table + 15) as *mut u8, 0);
    }

    // Command table PRDT at 0x80: DBA (64-bit), reserved, then DBC plus the
    // interrupt bit. DBC is zero-based, so the entry count and the byte count
    // both come from the plan.
    let mut index = 0;
    while index < plan.count {
        let entry = entries[index];
        let at = table + prdt::PRDT_OFFSET as u64 + index as u64 * prdt::PRD_ENTRY_BYTES as u64;
        // SAFETY: the entry offset is bounded by PRDT_OFFSET plus the plan
        // count, which stays inside the 4096-byte page (checked above); the page
        // holds the command table for slot 0 and nothing else writes it.
        unsafe {
            ptr::write_volatile(at as *mut u64, entry.address);
            ptr::write_volatile((at + 8) as *mut u32, 0);
            ptr::write_volatile(
                (at + 12) as *mut u32,
                entry.dbc() | if interrupt { PRD_INTERRUPT } else { 0 },
            );
        }
        index += 1;
    }

    mmio_write32(base, pbase + PX_CI, COMMAND_SLOT);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, pbase + PX_CI) & COMMAND_SLOT == 0 {
            let status = mmio_read32(base, pbase + PX_IS);
            let tfd = mmio_read32(base, pbase + PX_TFD);
            // SAFETY: the slot-0 command header is still mapped and the HBA has
            // finished with command slot 0 (PxCI cleared).
            let word = unsafe { ptr::read_volatile((cmd + 4) as *const u32) };
            // AHCI 1.3.1 puts PRDBC in DW1 bits 31:16. QEMU stores the raw byte
            // count in the whole DWORD, so both layouts are accepted here.
            let prdbc_high = word >> 16;
            let prdbc = if prdbc_high != 0 { prdbc_high } else { word & 0xFFFF };
            let dw0 = unsafe { ptr::read_volatile(cmd as *const u32) };
            LAST_PRDTL.store(dw0 >> 16, Ordering::Relaxed);
            LAST_PRDBC.store(prdbc, Ordering::Relaxed);
            LAST_TFD.store(tfd, Ordering::Relaxed);
            if status & IS_TFES != 0 || tfd & TFD_ERR != 0 {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(refuse(TransferError::Port));
            }
            // PRDBC above the programmed length means the HBA moved more bytes
            // than this driver described: treat it as a failure, never as data.
            if prdbc as usize > bytes {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(refuse(TransferError::Overrun(prdbc)));
            }
            TRANSFERS.fetch_add(1, Ordering::Relaxed);
            return Ok(prdbc);
        }
        core::hint::spin_loop();
    }
    FAILED.fetch_add(1, Ordering::Relaxed);
    Err(refuse(TransferError::Timeout))
}

/// Program one ATAPI PACKET command with a DMA data stage. The packet lives in
/// the command table ACMD field at 0x40 and the PRDT starts at 0x80, so the
/// command table layout matches the one the ATA path uses.
fn atapi_command(
    base: u64,
    port: u8,
    cdb: &[u8; 12],
    buffer: &mut dma::Buffer,
    bytes: usize,
    read: bool,
) -> Result<u32, TransferError> {
    if bytes == 0 || bytes > dma::PAGE_BYTES || bytes % 512 != 0 {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    let mut entries = [prdt::Entry::ZERO; PRD_ENTRIES_PER_TRANSFER];
    let plan = match prdt::build(buffer.address(), bytes, dma::PAGE_BYTES, &mut entries) {
        Ok(plan) => plan,
        Err(error) => return Err(refuse(TransferError::Plan(error))),
    };
    let prdtl = plan.prdtl();
    if let Err(error) = prdt::check_prdtl(plan, prdtl) {
        return Err(refuse(TransferError::Plan(error)));
    }
    if !wait_port_ready(base, port) {
        LAST_TFD.store(mmio_read32(base, port_offset(port) + PX_TFD), Ordering::Relaxed);
        return Err(refuse(TransferError::NotReady));
    }
    let pbase = port_offset(port);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let table = page_address(ptr::addr_of!(TABLE));
    clear_page(cmd);
    clear_page(page_address(ptr::addr_of!(FIS)));
    clear_page(table);
    mmio_write32(base, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, pbase + PX_SERR, 0xFFFF_FFFF);
    let flags = CMD_CFL_DWORDS
        | CMD_CLEAR_BUSY
        | CMD_ATAPI
        | if read { 0 } else { CMD_WRITE };
    unsafe {
        ptr::write_volatile(cmd as *mut u32, flags | ((prdtl as u32) << 16));
        ptr::write_volatile((cmd + 4) as *mut u32, 0);
        ptr::write_volatile((cmd + 8) as *mut u32, table as u32);
        ptr::write_volatile((cmd + 12) as *mut u32, (table >> 32) as u32);
    }
    // H2D Register FIS for PACKET (0xA0): feature bit 0 selects DMA and the
    // byte count limit sits in LBA mid/high (FIS bytes 5 and 6).
    unsafe {
        ptr::write_volatile((table + 0) as *mut u8, 0x27);
        ptr::write_volatile((table + 1) as *mut u8, 0x80);
        ptr::write_volatile((table + 2) as *mut u8, 0xA0);
        ptr::write_volatile((table + 3) as *mut u8, 0x01);
        ptr::write_volatile((table + 4) as *mut u8, 0);
        ptr::write_volatile((table + 5) as *mut u8, bytes as u8);
        ptr::write_volatile((table + 6) as *mut u8, (bytes >> 8) as u8);
        ptr::write_volatile((table + 7) as *mut u8, 0x40);
        let mut index = 0usize;
        while index < cdb.len() {
            ptr::write_volatile((table + CMD_TABLE_ACMD + index as u64) as *mut u8, cdb[index]);
            index += 1;
        }
    }
    let mut index = 0;
    while index < plan.count {
        let entry = entries[index];
        let at = table + prdt::PRDT_OFFSET as u64 + index as u64 * prdt::PRD_ENTRY_BYTES as u64;
        unsafe {
            ptr::write_volatile(at as *mut u64, entry.address);
            ptr::write_volatile((at + 8) as *mut u32, 0);
            ptr::write_volatile((at + 12) as *mut u32, entry.dbc());
        }
        index += 1;
    }
    mmio_write32(base, pbase + PX_CI, COMMAND_SLOT);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, pbase + PX_CI) & COMMAND_SLOT == 0 {
            let status = mmio_read32(base, pbase + PX_IS);
            let tfd = mmio_read32(base, pbase + PX_TFD);
            let word = unsafe { ptr::read_volatile((cmd + 4) as *const u32) };
            let prdbc_high = word >> 16;
            let prdbc = if prdbc_high != 0 { prdbc_high } else { word & 0xFFFF };
            let dw0 = unsafe { ptr::read_volatile(cmd as *const u32) };
            LAST_PRDTL.store(dw0 >> 16, Ordering::Relaxed);
            LAST_PRDBC.store(prdbc, Ordering::Relaxed);
            LAST_TFD.store(tfd, Ordering::Relaxed);
            if status & IS_TFES != 0 || tfd & TFD_ERR != 0 {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(TransferError::Port);
            }
            if prdbc as usize > bytes {
                FAILED.fetch_add(1, Ordering::Relaxed);
                return Err(refuse(TransferError::Overrun(prdbc)));
            }
            TRANSFERS.fetch_add(1, Ordering::Relaxed);
            return Ok(prdbc);
        }
        core::hint::spin_loop();
    }
    FAILED.fetch_add(1, Ordering::Relaxed);
    Err(TransferError::Timeout)
}

/// Read one 512-byte sector from the ATAPI CD-ROM by reading the 2048-byte
/// CD sector that contains it and slicing out the requested block.
pub fn cd_read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || !info.atapi {
        return false;
    }
    let Some(byte_offset) = lba.checked_mul(512) else {
        return false;
    };
    let block = byte_offset / 2048;
    if block > u32::MAX as u64 {
        return false;
    }
    let within = (byte_offset % 2048) as usize;
    let Some(mut buffer) = dma::Buffer::acquire() else {
        refuse(TransferError::DmaUnavailable);
        return false;
    };
    buffer.zero();
    let cdb = [
        0x28,
        0,
        (block >> 24) as u8,
        (block >> 16) as u8,
        (block >> 8) as u8,
        block as u8,
        0,
        0,
        1,
        0,
        0,
        0,
    ];
    if atapi_command(info.bar, info.port, &cdb, &mut buffer, 2048, true).is_err() {
        return false;
    }
    out.copy_from_slice(&buffer.as_slice()[within..within + 512]);
    true
}

/// Issue one non-NCQ READ DMA EXT for one 512-byte sector.
fn read_sector_raw(base: u64, port: u8, lba: u64, out: &mut [u8; 512], interrupt: bool) -> bool {
    let Some(mut buffer) = dma::Buffer::acquire() else {
        refuse(TransferError::DmaUnavailable);
        return false;
    };
    buffer.zero();
    // Sentinel: unchanged after completion means the HBA did not perform DMA.
    // SAFETY: the lease is exclusive and these four bytes lie inside the page.
    unsafe { ptr::write_volatile(buffer.address() as *mut u32, DMA_SENTINEL) };
    if transfer(base, port, lba, &mut buffer, out.len(), false, interrupt, 0x25).is_err() {
        return false;
    }
    // SAFETY: the transfer wrote at most `out.len()` bytes into the leased page,
    // and the destination is a 512-byte array owned by the caller.
    unsafe {
        ptr::copy_nonoverlapping(buffer.as_slice().as_ptr(), out.as_mut_ptr(), out.len());
    }
    // SAFETY: the lease is still alive, so reading back the first word is valid.
    let data_word = unsafe { ptr::read_volatile(buffer.address() as *const u32) };
    let stats = transfer_stats();
    unsafe { INFO_DEBUG = (buffer.address(), buffer.address(), stats.last_tfd, data_word) };
    true
}

/// Issue one non-NCQ WRITE DMA EXT for one 512-byte sector.
fn write_sector_raw(base: u64, port: u8, lba: u64, input: &[u8; 512]) -> bool {
    let Some(mut buffer) = dma::Buffer::acquire() else {
        refuse(TransferError::DmaUnavailable);
        return false;
    };
    buffer.zero();
    // Copy the payload before submitting the command; the HBA owns the page
    // until PxCI clears.
    buffer.as_mut_slice()[0..input.len()].copy_from_slice(input);
    transfer(base, port, lba, &mut buffer, input.len(), true, false, 0x35).is_ok()
}

/// Read `out.len()` whole sectors in one DMA command.
///
/// The length is bounded by one DMA page, so a caller can never ask the driver
/// for a transfer larger than the buffer it owns.
pub fn read_sectors(lba: u64, out: &mut [u8]) -> Result<usize, TransferError> {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        return Err(TransferError::NotReady);
    }
    if out.is_empty() || out.len() > dma::PAGE_BYTES {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return Err(refuse(TransferError::DmaUnavailable));
    };
    buffer.zero();
    let bytes = out.len();
    transfer(info.bar, info.port, lba, &mut buffer, bytes, false, false, 0x25)?;
    out.copy_from_slice(&buffer.as_slice()[..bytes]);
    Ok(bytes)
}

/// Write `input.len()` whole sectors in one DMA command. The length is bounded
/// by one DMA page, and the caller must flush before calling the write durable.
pub fn write_sectors(lba: u64, input: &[u8]) -> Result<usize, TransferError> {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        return Err(TransferError::NotReady);
    }
    if input.is_empty() || input.len() > dma::PAGE_BYTES {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return Err(refuse(TransferError::DmaUnavailable));
    };
    buffer.zero();
    let bytes = input.len();
    buffer.as_mut_slice()[..bytes].copy_from_slice(input);
    transfer(info.bar, info.port, lba, &mut buffer, bytes, true, false, 0x35).map(|_| bytes)
}

/// One implemented SATA port with a device, as IDENTIFY DEVICE reports it.
#[derive(Clone, Copy)]
pub struct PortInfo {
    pub port: u8,
    pub present: bool,
    pub model: [u8; 40],
    pub model_len: usize,
    pub sectors: u64,
}

impl PortInfo {
    pub const EMPTY: PortInfo = PortInfo {
        port: 0,
        present: false,
        model: [0; 40],
        model_len: 0,
        sectors: 0,
    };
}

pub const MAX_INSTALL_PORTS: usize = 32;

/// Capacity in 512-byte sectors, one slot per AHCI port. Zero means the port
/// has no device or IDENTIFY did not answer, and every range is refused.
static PORT_SECTORS: [AtomicU64; MAX_INSTALL_PORTS] =
    [const { AtomicU64::new(0) }; MAX_INSTALL_PORTS];

fn identify_word(data: &[u8; 512], index: usize) -> u16 {
    u16::from_le_bytes([data[index * 2], data[index * 2 + 1]])
}

/// The IDENTIFY capacity of one port, in 512-byte sectors.
pub fn port_capacity(port: u8) -> u64 {
    let slot = port as usize;
    if slot >= MAX_INSTALL_PORTS {
        return 0;
    }
    PORT_SECTORS[slot].load(Ordering::Acquire)
}

fn range_error(lba: u64, count: u64, capacity: u64) -> TransferError {
    crate::kprintln!(
        "[ahci] refuse      LBA {} + {} past capacity {}",
        lba,
        count,
        capacity
    );
    TransferError::OutOfRange {
        lba,
        count,
        capacity,
    }
}

fn check_port_range(port: u8, lba: u64, count: u64) -> Result<(), TransferError> {
    let capacity = port_capacity(port);
    if capacity == 0 {
        return Err(TransferError::NotReady);
    }
    let Some(end) = lba.checked_add(count) else {
        return Err(range_error(lba, count, capacity));
    };
    if lba >= capacity || end > capacity {
        return Err(range_error(lba, count, capacity));
    }
    Ok(())
}

/// Send IDENTIFY DEVICE (0xEC) through the same DMA path every other command
/// uses. The returned 512 bytes are the ATA identify block.
fn identify_port(port: u8) -> Option<[u8; 512]> {
    let info = unsafe { INFO };
    if !info.found || info.bar == 0 {
        return None;
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        refuse(TransferError::DmaUnavailable);
        return None;
    };
    buffer.zero();
    transfer(info.bar, port, 0, &mut buffer, 512, false, false, 0xEC).ok()?;
    let mut data = [0u8; 512];
    data.copy_from_slice(&buffer.as_slice()[..512]);
    Some(data)
}

/// Enumerate every implemented AHCI port with an attached ATA device. The
/// model string and the capacity come from the drive, not from a table.
/// The loop is bounded by the controller's implemented-port count.
pub fn ports() -> ([PortInfo; MAX_INSTALL_PORTS], usize) {
    let mut list = [PortInfo::EMPTY; MAX_INSTALL_PORTS];
    let info = unsafe { INFO };
    if !info.found || info.bar == 0 {
        return (list, 0);
    }
    let cap = mmio_read32(info.bar, HBA_CAP);
    let implemented = mmio_read32(info.bar, HBA_PI);
    let port_count = ((cap & 0x1F) + 1).min(MAX_INSTALL_PORTS as u32);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    let mut port = 0u8;
    let mut count = 0usize;
    while (port as u32) < port_count && count < MAX_INSTALL_PORTS {
        if implemented & (1 << port) == 0 {
            port += 1;
            continue;
        }
        let ssts = mmio_read32(info.bar, port_offset(port) + PX_SSTS);
        let signature = mmio_read32(info.bar, port_offset(port) + PX_SIG);
        if ssts & 0xF != 3 || signature != SATA_SIG_ATA {
            port += 1;
            continue;
        }
        if !start_port(info.bar, port, cmd, fis) {
            port += 1;
            continue;
        }
        if let Some(data) = identify_port(port) {
            let mut model = [0u8; 40];
            let mut index = 0usize;
            while index < 20 {
                let unit = identify_word(&data, 27 + index);
                model[index * 2] = (unit >> 8) as u8;
                model[index * 2 + 1] = unit as u8;
                index += 1;
            }
            let mut model_len = 40usize;
            while model_len > 0 && (model[model_len - 1] == b' ' || model[model_len - 1] == 0) {
                model_len -= 1;
            }
            let mut sectors = (identify_word(&data, 100) as u64)
                | ((identify_word(&data, 101) as u64) << 16)
                | ((identify_word(&data, 102) as u64) << 32)
                | ((identify_word(&data, 103) as u64) << 48);
            if sectors == 0 {
                sectors = (identify_word(&data, 60) as u64)
                    | ((identify_word(&data, 61) as u64) << 16);
            }
            PORT_SECTORS[port as usize].store(sectors, Ordering::Release);
            list[count] = PortInfo {
                port,
                present: true,
                model,
                model_len,
                sectors,
            };
            count += 1;
        }
        port += 1;
    }
    (list, count)
}

/// Read whole sectors from one explicit port, bounded by the capacity that
/// IDENTIFY reported for that port. Used by the installer for the source and
/// the target alike.
pub fn read_port(port: u8, lba: u64, out: &mut [u8]) -> Result<usize, TransferError> {
    let info = unsafe { INFO };
    if !info.found || info.bar == 0 {
        return Err(TransferError::NotReady);
    }
    if out.is_empty() || out.len() % 512 != 0 || out.len() > dma::PAGE_BYTES {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    check_port_range(port, lba, (out.len() / 512) as u64)?;
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return Err(refuse(TransferError::DmaUnavailable));
    };
    buffer.zero();
    let bytes = out.len();
    transfer(info.bar, port, lba, &mut buffer, bytes, false, false, 0x25)?;
    out.copy_from_slice(&buffer.as_slice()[..bytes]);
    Ok(bytes)
}

/// Write whole sectors to one explicit port. The range check against the real
/// capacity runs before a single byte reaches the controller.
pub fn write_port(port: u8, lba: u64, input: &[u8]) -> Result<usize, TransferError> {
    let info = unsafe { INFO };
    if !info.found || info.bar == 0 {
        return Err(TransferError::NotReady);
    }
    if input.is_empty() || input.len() % 512 != 0 || input.len() > dma::PAGE_BYTES {
        return Err(refuse(TransferError::Plan(prdt::PlanError::Overlong)));
    }
    check_port_range(port, lba, (input.len() / 512) as u64)?;
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return Err(refuse(TransferError::DmaUnavailable));
    };
    buffer.zero();
    let bytes = input.len();
    buffer.as_mut_slice()[..bytes].copy_from_slice(input);
    transfer(info.bar, port, lba, &mut buffer, bytes, true, false, 0x35).map(|_| bytes)
}

/// FLUSH CACHE EXT on one explicit port.
pub fn flush_port(port: u8) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.bar == 0 {
        return false;
    }
    let base = info.bar;
    if !wait_port_ready(base, port) {
        return false;
    }
    let pbase = port_offset(port);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    let table = page_address(ptr::addr_of!(TABLE));
    clear_page(cmd);
    clear_page(fis);
    clear_page(table);
    mmio_write32(base, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, pbase + PX_SERR, 0xFFFF_FFFF);
    unsafe {
        ptr::write_volatile((cmd + 0) as *mut u32, CMD_CFL_DWORDS | CMD_CLEAR_BUSY);
        ptr::write_volatile((cmd + 4) as *mut u32, 0);
        ptr::write_volatile((cmd + 8) as *mut u32, table as u32);
        ptr::write_volatile((cmd + 12) as *mut u32, (table >> 32) as u32);
        ptr::write_volatile((table + 0) as *mut u8, 0x27);
        ptr::write_volatile((table + 1) as *mut u8, 0x80);
        ptr::write_volatile((table + 2) as *mut u8, 0xEA);
        ptr::write_volatile((table + 3) as *mut u8, 0);
    }
    mmio_write32(base, pbase + PX_CI, 1);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, pbase + PX_CI) & 1 == 0 {
            let status = mmio_read32(base, pbase + PX_IS);
            let tfd = mmio_read32(base, pbase + PX_TFD);
            return status & IS_TFES == 0 && tfd & TFD_ERR == 0;
        }
        core::hint::spin_loop();
    }
    false
}

/// Report of the descriptor and sector test.
#[derive(Clone, Copy)]
pub struct TransferReport {
    pub ok: bool,
    pub checks: usize,
    pub failures: usize,
    pub sectors: usize,
    pub prdtl: u32,
    pub prdbc: u32,
    pub readback: bool,
    pub refused: u64,
    pub plan_refused: u64,
    pub error: &'static str,
}

/// Exercise the fixed DMA path on the real controller: one sector, then a full
/// DMA page of eight sectors, then write those same eight sectors back and read
/// them again.
///
/// The eight sectors are written with the bytes that were just read, so the
/// medium keeps its content; the test still covers WRITE DMA EXT, the sector
/// count field, PRDTL and PRDBC in both directions.
pub fn transfer_test() -> TransferReport {
    let mut report = TransferReport {
        ok: false,
        checks: 0,
        failures: 0,
        sectors: 0,
        prdtl: 0,
        prdbc: 0,
        readback: false,
        refused: 0,
        plan_refused: 0,
        error: "AHCI port is not initialized",
    };
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        report.checks = 1;
        report.failures = 1;
        return report;
    }

    // Smallest legal transfer: one sector.
    let mut single = [0u8; 512];
    let single_ok = read_sector_raw(info.bar, info.port, 0, &mut single, false);
    report.checks += 1;
    if !single_ok {
        report.failures += 1;
    }

    // Full DMA page: eight sectors, one PRD, 4096 bytes.
    let mut page = [0u8; 8 * 512];
    let page_ok = read_sectors(0, &mut page).is_ok();
    report.checks += 1;
    if !page_ok {
        report.failures += 1;
    }
    let after_read = transfer_stats();
    report.prdtl = after_read.last_prdtl;
    report.prdbc = after_read.last_prdbc;
    report.sectors = page.len() / 512;
    report.checks += 2;
    if report.prdtl != 1 {
        report.failures += 1;
    }
    if report.prdbc as usize != page.len() {
        report.failures += 1;
    }

    // Write the same bytes back, then read and compare.
    let write_ok = write_sectors(0, &page).is_ok();
    report.checks += 1;
    if !write_ok {
        report.failures += 1;
    }
    let mut readback = [0u8; 8 * 512];
    let readback_ok = read_sectors(0, &mut readback).is_ok();
    report.checks += 1;
    if !readback_ok {
        report.failures += 1;
    }
    report.readback = readback_ok && readback == page;
    report.checks += 1;
    if !report.readback {
        report.failures += 1;
    }

    let stats = transfer_stats();
    report.refused = stats.refused;
    report.plan_refused = stats.plan_refused;
    report.ok = report.failures == 0;
    report.error = if report.ok {
        "ok"
    } else {
        "sector transfer test failed"
    };
    crate::kprintln!(
        "[ahci] transfer    {} sectors | prdtl {} | prdbc {} | readback {} | refused {} | plan rejects {}",
        report.sectors,
        report.prdtl,
        report.prdbc,
        if report.readback { "ok" } else { "bad" },
        report.refused,
        report.plan_refused
    );
    report
}

/// Persist one sector. This is intentionally a single-sector, polling write:
/// the directory store writes its small record area serially and flushes it.
pub fn write_sector(lba: u64, input: &[u8; 512]) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        return false;
    }
    write_sector_raw(info.bar, info.port, lba, input)
}

/// Flush the drive's volatile write cache after a persistence commit.
pub fn flush_cache() -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        return false;
    }
    flush_port(info.port)
}

fn page_address(page: *const DmaPage) -> u64 {
    page as *const u8 as u64
}

fn find_controller() -> Option<pci::Device> {
    for index in 0..pci::MAX_DEVICES {
        let Some(device) = pci::device(index) else {
            break;
        };
        // AHCI is class 01 (mass storage), subclass 06 (SATA), prog-if 01.
        if device.class == 0x01
            && device.subclass == 0x06
            && device.prog_if == 0x01
            && !device.bar_io[5]
            && device.bars[5] != 0
        {
            return Some(device);
        }
    }
    None
}

/// Find the controller, bring up one ATA port and read LBA 0. Read-only.
pub fn init() -> Info {
    init_for(crate::bootinfo::MEDIUM_UNKNOWN)
}

/// Bring up the port that matches the boot medium: an ATAPI CD-ROM when the
/// loader came from a CD, otherwise the first ATA disk (falling back to ATAPI).
pub fn init_for(boot_medium: u32) -> Info {
    let mut report = Info {
        error: "",
        ..Info::EMPTY
    };
    let Some(device) = find_controller() else {
        report.error = "no AHCI controller in PCI scan";
        unsafe { INFO = report };
        return report;
    };
    report.found = true;
    report.bar = device.bars[5];
    if !paging::map_mmio(report.bar, 0x2000) {
        report.error = "AHCI ABAR mapping failed";
        unsafe { INFO = report };
        return report;
    }
    let abar = report.bar;
    let cap = mmio_read32(abar, HBA_CAP);
    let implemented = mmio_read32(abar, HBA_PI);
    report.version = mmio_read32(abar, HBA_VS);
    report.implemented_ports = implemented;
    let ports = ((cap & 0x1F) + 1).min(32);

    // AHCI enable is sticky; set it without touching other GHC bits.
    let ghc = mmio_read32(abar, HBA_GHC);
    mmio_write32(abar, HBA_GHC, ghc | (1 << 31));

    let mut ata = None;
    let mut atapi = None;
    for port in 0..ports as u8 {
        if implemented & (1 << port) == 0 {
            continue;
        }
        let ssts = mmio_read32(abar, port_offset(port) + PX_SSTS);
        let signature = mmio_read32(abar, port_offset(port) + PX_SIG);
        if ssts & 0xF != 3 {
            continue;
        }
        if signature == SATA_SIG_ATA && ata.is_none() {
            ata = Some((port, ssts, signature));
        } else if signature == SATA_SIG_ATAPI && atapi.is_none() {
            atapi = Some((port, ssts, signature));
        }
    }
    let chosen = if boot_medium == crate::bootinfo::MEDIUM_CD && atapi.is_some() {
        atapi.map(|item| (item.0, item.1, item.2, true))
    } else {
        ata.map(|item| (item.0, item.1, item.2, false))
            .or_else(|| atapi.map(|item| (item.0, item.1, item.2, true)))
    };
    let Some((port, ssts, signature, is_atapi)) = chosen
    else {
        report.error = "no ATA disk or ATAPI CD-ROM on an implemented AHCI port";
        unsafe { INFO = report };
        return report;
    };
    report.port = port;
    report.ssts = ssts;
    report.signature = signature;
    report.atapi = is_atapi;
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    if !start_port(abar, port, cmd, fis) {
        report.error = "AHCI port did not enter ST/FRE state";
        report.tfd = mmio_read32(abar, port_offset(port) + PX_TFD);
        unsafe { INFO = report };
        return report;
    }
    if is_atapi {
        report.error = "";
        report.sector_read = true;
        unsafe { INFO = report };
        return report;
    }
    let mut sector = [0u8; 512];
    report.sector_read = read_sector_raw(abar, port, 0, &mut sector, false);
    if !report.sector_read {
        report.error = "READ DMA EXT LBA 0 failed";
        report.tfd = mmio_read32(abar, port_offset(port) + PX_TFD);
        report.last_tfd = report.tfd;
        report.last_is = mmio_read32(abar, port_offset(port) + PX_IS);
        report.last_serr = mmio_read32(abar, port_offset(port) + PX_SERR);
        report.last_ci = mmio_read32(abar, port_offset(port) + PX_CI);
        report.last_cmd = mmio_read32(abar, port_offset(port) + PX_CMD);
        report.last_clb = mmio_read32(abar, port_offset(port) + PX_CLB);
        report.last_fb = mmio_read32(abar, port_offset(port) + PX_FB);
        report.last_sact = mmio_read32(abar, port_offset(port) + 0x34);
        let cmd = page_address(ptr::addr_of!(CMD_LIST));
        // DW1 bits 31:16 are PRDBC: the bytes the HBA reports it moved.
        let header_dw1 = unsafe { ptr::read_volatile((cmd + 4) as *const u32) };
        report.last_prdbc = header_dw1 >> 16;
        report.cmd_dw0 = unsafe { ptr::read_volatile(cmd as *const u32) };
        report.cmd_dw1 = unsafe { ptr::read_volatile((cmd + 4) as *const u32) };
        report.cmd_ctba_low = unsafe { ptr::read_volatile((cmd + 8) as *const u32) };
        report.cmd_ctba_high = unsafe { ptr::read_volatile((cmd + 12) as *const u32) };
        unsafe { INFO = report };
        return report;
    }
    report.signature_word = u16::from_le_bytes([sector[510], sector[511]]);
    report.first_bytes.copy_from_slice(&sector[0..8]);
    let (data_address, data_phys, tfd, data_word) = unsafe { INFO_DEBUG };
    report.data_address = data_address;
    report.data_phys = data_phys;
    report.data_word = data_word;
    report.data_touched = report.data_word != 0xA5A5_A5A5;
    report.last_tfd = tfd;
    report.last_ci = mmio_read32(abar, port_offset(port) + PX_CI);
    report.last_is = mmio_read32(abar, port_offset(port) + PX_IS);
    // DW1 bits 31:16 are PRDBC, the byte count the HBA reports; bits 15:0 are
    // PRDTL, the entry count this driver programmed.
    let header_dw1 = unsafe {
        ptr::read_volatile((page_address(ptr::addr_of!(CMD_LIST)) + 4) as *const u32)
    };
    report.last_prdbc = header_dw1 >> 16;
    report.last_cmd = mmio_read32(abar, port_offset(port) + PX_CMD);
    // A sector source is only useful if the disk reports the MBR signature; a
    // blank disk may legitimately lack it, but callers must see that fact.
    if report.signature_word != 0xAA55 {
        report.error = "sector 0 read but has no 0xAA55 signature";
    }
    unsafe { INFO = report };
    report
}

/// True when an ATA disk port is active and can take READ/WRITE DMA EXT.
pub fn ata_available() -> bool {
    let info = unsafe { INFO };
    info.found && info.port != 0xFF && !info.atapi
}

/// True when an ATAPI CD-ROM port is active. The media is read-only.
pub fn atapi_available() -> bool {
    let info = unsafe { INFO };
    info.found && info.port != 0xFF && info.atapi
}

/// Read one sector through the already-configured port. Used by the future GPT
/// parser; this function never writes to the disk.
pub fn read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF || info.atapi {
        return false;
    }
    read_sector_raw(info.bar, info.port, lba, out, false)
}

#[derive(Clone, Copy)]
pub struct IrqTestReport {
    pub ok: bool,
    pub gsi: u32,
    pub vector: u8,
    pub link: u8,
    pub pirq: u8,
    pub interrupts: u64,
    pub target_cpu: usize,
    pub destination: u8,
    pub handler_cpu: usize,
    pub handler_apic: u32,
    pub affinity_ok: bool,
    pub sector_read: bool,
    pub port_is: u32,
    pub port_ci: u32,
    pub ghc: u32,
    pub error: &'static str,
}

impl IrqTestReport {
    const EMPTY: Self = Self {
        ok: false,
        gsi: 0,
        vector: 0,
        link: 0xFF,
        pirq: 0xFF,
        interrupts: 0,
        target_cpu: usize::MAX,
        destination: 0xFF,
        handler_cpu: usize::MAX,
        handler_apic: 0xFF,
        affinity_ok: false,
        sector_read: false,
        port_is: 0,
        port_ci: 0,
        ghc: 0,
        error: "not attempted",
    };
}

/// Real AHCI level-interrupt handler. Clearing PX_IS deasserts the chipset line
/// before the generic dispatcher sends the LAPIC EOI.
pub fn interrupt_handler() {
    IRQ_CPU.store(smp::current_index(), Ordering::Release);
    IRQ_APIC.store(apic::cpuid_apic_id(), Ordering::Release);
    let bar = IRQ_BAR.load(Ordering::Acquire);
    let port = IRQ_PORT.load(Ordering::Acquire);
    if bar == 0 || port == 0xFF {
        return;
    }
    let pbase = PORT_BASE + (port as u64) * PORT_STRIDE;
    let status = mmio_read32(bar, pbase + PX_IS);
    if status != 0 {
        mmio_write32(bar, pbase + PX_IS, status);
    }
    IRQ_STATUS.store(status, Ordering::Release);
    IRQ_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Route the AHCI controller's INTx pin, issue one READ DMA EXT with IOC and
/// require an actual interrupt completion. This is a hardware-path test, not a
/// synthetic counter: no PASS is reported if the IOAPIC line stays silent.
pub fn interrupt_test(destination: u8, target_cpu: usize) -> IrqTestReport {
    let mut report = IrqTestReport::EMPTY;
    report.destination = destination;
    report.target_cpu = target_cpu;
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF {
        report.error = "AHCI port is not initialized";
        return report;
    }
    let Some(controller) = find_controller() else {
        report.error = "AHCI controller disappeared from PCI scan";
        return report;
    };

    IRQ_BAR.store(info.bar, Ordering::Release);
    IRQ_PORT.store(info.port, Ordering::Release);
    IRQ_COUNT.store(0, Ordering::Release);
    IRQ_STATUS.store(0, Ordering::Release);
    IRQ_CPU.store(usize::MAX, Ordering::Release);
    IRQ_APIC.store(0xFF, Ordering::Release);
    let route = match irq::route_pci_on(&controller, destination, interrupt_handler, "ahci") {
        Ok(route) => route,
        Err(error) => {
            report.error = error;
            IRQ_BAR.store(0, Ordering::Release);
            IRQ_PORT.store(0xFF, Ordering::Release);
            return report;
        }
    };
    report.gsi = route.gsi;
    report.vector = route.vector;
    report.link = route.link;
    report.pirq = route.pirq;
    let irq_flags = interrupts::irq_save();
    interrupts::enable();

    let bar = info.bar;
    let port = info.port;
    let pbase = PORT_BASE + (port as u64) * PORT_STRIDE;
    let ghc_before = mmio_read32(bar, HBA_GHC);
    // Clear stale port status before enabling the level source, then enable
    // controller and port interrupt delivery.
    mmio_write32(bar, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(bar, HBA_GHC, ghc_before | GHC_IE | (1 << 31));
    mmio_write32(bar, pbase + PX_IE, PORT_IE_DHRS | PORT_IE_DPS | PORT_IE_TFES);

    let mut sector = [0u8; 512];
    let sector_read = read_sector_raw(bar, port, 0, &mut sector, true);
    // The command may clear CI just before the level interrupt is dispatched.
    // Give the IOAPIC a bounded window to deliver it.
    let deadline = unsafe { core::arch::x86_64::_rdtsc() }
        + crate::cpu::info().tsc_hz.max(1) / 10;
    while IRQ_COUNT.load(Ordering::Acquire) == 0
        && unsafe { core::arch::x86_64::_rdtsc() } < deadline
    {
        core::hint::spin_loop();
    }
    let interrupts = IRQ_COUNT.load(Ordering::Acquire);
    report.interrupts = interrupts;
    report.handler_cpu = IRQ_CPU.load(Ordering::Acquire);
    report.handler_apic = IRQ_APIC.load(Ordering::Acquire);
    report.affinity_ok = report.handler_apic == destination as u32
        && report.handler_cpu == target_cpu;
    report.sector_read = sector_read;
    report.port_is = mmio_read32(bar, pbase + PX_IS);
    report.port_ci = mmio_read32(bar, pbase + PX_CI);
    report.ghc = mmio_read32(bar, HBA_GHC);

    // Disable the source first, then mask the IOAPIC route. This avoids a
    // level storm while the vector is released.
    mmio_write32(bar, pbase + PX_IE, 0);
    mmio_write32(bar, HBA_GHC, (ghc_before | (1 << 31)) & !GHC_IE);
    mmio_write32(bar, pbase + PX_IS, 0xFFFF_FFFF);
    let masked = irq::unroute(route.vector);
    IRQ_BAR.store(0, Ordering::Release);
    IRQ_PORT.store(0xFF, Ordering::Release);
    interrupts::irq_restore(irq_flags);

    if !masked {
        report.error = "IOAPIC route mask readback failed";
    } else if !sector_read {
        report.error = "AHCI READ DMA EXT with IOC failed";
    } else if interrupts == 0 {
        report.error = "no AHCI interrupt observed on the routed INTx line";
    } else if !report.affinity_ok {
        report.error = "AHCI interrupt was delivered on the wrong CPU";
    } else {
        report.ok = true;
        report.error = "ok";
    }
    report
}
