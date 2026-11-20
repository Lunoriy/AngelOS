//! ANGEL STORAGE — minimal single-sector AHCI path (M4.2/M4.4).
//!
//! Finds the AHCI controller through the PCIe ECAM scan, maps its ABAR, selects
//! one SATA disk port and issues single-sector `READ DMA EXT` (0x25),
//! `WRITE DMA EXT` (0x35) and `FLUSH CACHE EXT` (0xEA) commands. DMA uses
//! identity-mapped, page-aligned kernel BSS buffers; the command list, FIS and
//! command table are zeroed before each use.
//!
//! This is a verified sector source for the GPT parser and the persistent
//! metadata store, not a general block layer and not a filesystem. There is no
//! hot-plug, NCQ, error recovery or interrupt completion path.

use core::ptr;
use core::sync::atomic::{AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::{apic, dma, interrupts, irq, paging, pci, smp};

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
const CMD_IOC: u32 = 1 << 15;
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

const WAIT_SPINS: usize = 2_000_000;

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
    unsafe { ptr::write_bytes(address as *mut u8, 0, 4096) };
}

/// Issue one non-NCQ READ DMA EXT for one 512-byte sector.
fn read_sector_raw(base: u64, port: u8, lba: u64, out: &mut [u8; 512], interrupt: bool) -> bool {
    if lba > 0x0000_FFFF_FFFF_FFFF {
        return false;
    }
    if !wait_port_ready(base, port) {
        return false;
    }
    let pbase = port_offset(port);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    let table = page_address(ptr::addr_of!(TABLE));
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return false;
    };
    buffer.zero();
    let data = buffer.address();
    clear_page(cmd);
    clear_page(fis);
    clear_page(table);
    // Sentinel: unchanged after completion means the HBA did not perform DMA.
    unsafe { ptr::write_volatile(data as *mut u32, 0xA5A5_A5A5) };
    mmio_write32(base, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, pbase + PX_SERR, 0xFFFF_FFFF);

    // Command header: CFIS length 5 DWORDs, one PRDT entry, no write bit.
    // IOC (bit 15) is set only when the caller wants one real completion IRQ.
    let header = cmd;
    let command_flags = 5 | (1 << 16) | if interrupt { CMD_IOC } else { 0 };
    unsafe {
        ptr::write_volatile((header + 0) as *mut u32, command_flags);
        ptr::write_volatile((header + 4) as *mut u32, 512);
        // Command-header DW2/DW3 (offsets 0x08/0x0C) hold the command-table
        // physical address; DW4..DW7 at 0x10 are reserved.
        ptr::write_volatile((header + 8) as *mut u32, table as u32);
        ptr::write_volatile((header + 12) as *mut u32, (table >> 32) as u32);
    }

    // H2D Register FIS for READ DMA EXT (0x25), one sector. The FIS lives in
    // the command table at offset 0x00; the command-list header is separate.
    unsafe {
        let f = table;
        ptr::write_volatile((f + 0) as *mut u8, 0x27);
        ptr::write_volatile((f + 1) as *mut u8, 0x80);
        ptr::write_volatile((f + 2) as *mut u8, 0x25);
        ptr::write_volatile((f + 3) as *mut u8, 0);
        ptr::write_volatile((f + 4) as *mut u8, lba as u8);
        ptr::write_volatile((f + 5) as *mut u8, (lba >> 8) as u8);
        ptr::write_volatile((f + 6) as *mut u8, (lba >> 16) as u8);
        ptr::write_volatile((f + 7) as *mut u8, 0x40);
        ptr::write_volatile((f + 8) as *mut u8, (lba >> 24) as u8);
        ptr::write_volatile((f + 9) as *mut u8, (lba >> 32) as u8);
        ptr::write_volatile((f + 10) as *mut u8, (lba >> 40) as u8);
        ptr::write_volatile((f + 11) as *mut u8, 0);
        ptr::write_volatile((f + 12) as *mut u8, 1);
        ptr::write_volatile((f + 13) as *mut u8, 0);
        ptr::write_volatile((f + 14) as *mut u8, 0);
        ptr::write_volatile((f + 15) as *mut u8, 0);
    }

    // Command table: CFIS at 0x00, PRDT at 0x80 (AHCI 1.3 layout).
    unsafe {
        ptr::write_volatile((table + 0x80) as *mut u64, data);
        // PRDT entry: DBA (8 bytes), reserved (4 bytes), then DBC/flags.
        // DBC is zero-based, so 512 bytes is 511.
        ptr::write_volatile((table + 0x88) as *mut u32, 0);
        ptr::write_volatile(
            (table + 0x8C) as *mut u32,
            511 | if interrupt { PRD_INTERRUPT } else { 0 },
        );
    }

    mmio_write32(base, pbase + PX_CI, 1);
    for _ in 0..WAIT_SPINS {
        if mmio_read32(base, pbase + PX_CI) & 1 == 0 {
            let status = mmio_read32(base, pbase + PX_IS);
            let tfd = mmio_read32(base, pbase + PX_TFD);
            if status & IS_TFES != 0 || tfd & TFD_ERR != 0 {
                return false;
            }
            unsafe {
                ptr::copy_nonoverlapping(data as *const u8, out.as_mut_ptr(), 512);
            }
            let data_word = unsafe { ptr::read_volatile(data as *const u32) };
            unsafe { INFO_DEBUG = (data, data as u64, tfd, data_word) };
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

/// Issue one non-NCQ WRITE DMA EXT for one 512-byte sector. The same
/// page-aligned DMA page used by the read path is filled before the command is
/// submitted; the HBA owns it until PX_CI clears.
fn write_sector_raw(base: u64, port: u8, lba: u64, input: &[u8; 512]) -> bool {
    if lba > 0x0000_FFFF_FFFF_FFFF {
        return false;
    }
    if !wait_port_ready(base, port) {
        return false;
    }
    let pbase = port_offset(port);
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    let table = page_address(ptr::addr_of!(TABLE));
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return false;
    };
    buffer.zero();
    let data = buffer.address();
    clear_page(cmd);
    clear_page(fis);
    clear_page(table);
    // Copy the payload before submitting the command. The write flag lives in
    // command-header DW0 bit 6; PRDTL remains one entry.
    buffer.as_mut_slice()[0..512].copy_from_slice(input);
    mmio_write32(base, pbase + PX_IS, 0xFFFF_FFFF);
    mmio_write32(base, pbase + PX_SERR, 0xFFFF_FFFF);

    unsafe {
        ptr::write_volatile((cmd + 0) as *mut u32, 5 | (1 << 16) | (1 << 6));
        ptr::write_volatile((cmd + 4) as *mut u32, 512);
        ptr::write_volatile((cmd + 8) as *mut u32, table as u32);
        ptr::write_volatile((cmd + 12) as *mut u32, (table >> 32) as u32);
    }

    unsafe {
        let f = table;
        ptr::write_volatile((f + 0) as *mut u8, 0x27);
        ptr::write_volatile((f + 1) as *mut u8, 0x80);
        ptr::write_volatile((f + 2) as *mut u8, 0x35);
        ptr::write_volatile((f + 3) as *mut u8, 0);
        ptr::write_volatile((f + 4) as *mut u8, lba as u8);
        ptr::write_volatile((f + 5) as *mut u8, (lba >> 8) as u8);
        ptr::write_volatile((f + 6) as *mut u8, (lba >> 16) as u8);
        ptr::write_volatile((f + 7) as *mut u8, 0x40);
        ptr::write_volatile((f + 8) as *mut u8, (lba >> 24) as u8);
        ptr::write_volatile((f + 9) as *mut u8, (lba >> 32) as u8);
        ptr::write_volatile((f + 10) as *mut u8, (lba >> 40) as u8);
        ptr::write_volatile((f + 11) as *mut u8, 0);
        ptr::write_volatile((f + 12) as *mut u8, 1);
        ptr::write_volatile((f + 13) as *mut u8, 0);
        ptr::write_volatile((f + 14) as *mut u8, 0);
        ptr::write_volatile((f + 15) as *mut u8, 0);
    }

    unsafe {
        ptr::write_volatile((table + 0x80) as *mut u64, data);
        ptr::write_volatile((table + 0x88) as *mut u32, 0);
        ptr::write_volatile((table + 0x8C) as *mut u32, 511);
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

/// Persist one sector. This is intentionally a single-sector, polling write:
/// the directory store writes its small record area serially and flushes it.
pub fn write_sector(lba: u64, input: &[u8; 512]) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF {
        return false;
    }
    write_sector_raw(info.bar, info.port, lba, input)
}

/// Flush the drive's volatile write cache after a persistence commit.
pub fn flush_cache() -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF {
        return false;
    }
    let base = info.bar;
    let port = info.port;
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
        ptr::write_volatile((cmd + 0) as *mut u32, 5 | (1 << 16));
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

    let mut chosen = None;
    for port in 0..ports as u8 {
        if implemented & (1 << port) == 0 {
            continue;
        }
        let ssts = mmio_read32(abar, port_offset(port) + PX_SSTS);
        let signature = mmio_read32(abar, port_offset(port) + PX_SIG);
        if ssts & 0xF == 3 && signature == SATA_SIG_ATA {
            chosen = Some((port, ssts, signature));
            break;
        }
    }
    let Some((port, ssts, signature)) = chosen else {
        report.error = "no ATA disk on an implemented AHCI port";
        unsafe { INFO = report };
        return report;
    };
    report.port = port;
    report.ssts = ssts;
    report.signature = signature;
    let cmd = page_address(ptr::addr_of!(CMD_LIST));
    let fis = page_address(ptr::addr_of!(FIS));
    if !start_port(abar, port, cmd, fis) {
        report.error = "AHCI port did not enter ST/FRE state";
        report.tfd = mmio_read32(abar, port_offset(port) + PX_TFD);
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
        report.last_prdbc = unsafe { ptr::read_volatile((cmd + 4) as *const u32) };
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
    report.last_prdbc = unsafe { ptr::read_volatile((page_address(ptr::addr_of!(CMD_LIST)) + 4) as *const u32) };
    report.last_cmd = mmio_read32(abar, port_offset(port) + PX_CMD);
    // A sector source is only useful if the disk reports the MBR signature; a
    // blank disk may legitimately lack it, but callers must see that fact.
    if report.signature_word != 0xAA55 {
        report.error = "sector 0 read but has no 0xAA55 signature";
    }
    unsafe { INFO = report };
    report
}

/// Read one sector through the already-configured port. Used by the future GPT
/// parser; this function never writes to the disk.
pub fn read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    let info = unsafe { INFO };
    if !info.found || info.port == 0xFF {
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
