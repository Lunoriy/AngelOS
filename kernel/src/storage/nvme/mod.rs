//! ANGEL NVMe — controller/namespace bring-up and 512-byte block I/O.
//!
//! This is deliberately bounded: one admin queue pair, one I/O queue pair and
//! synchronous read/write/flush commands. Interrupts are masked and every
//! completion is polled with a fixed spin budget. It does not implement
//! multiple namespaces, PRP lists, MSI-X, queue management or async I/O.
//!
//! The protocol arithmetic (queue entry packing, completion phase/status
//! decoding, identify parsing and doorbell offsets) lives in `protocol.rs` and
//! is compiled by `tests/nvme_logic.rs` on the host.

mod protocol;

pub use protocol::Error;

use core::ptr;
use core::sync::atomic::{fence, AtomicBool, AtomicU16, AtomicU64, Ordering};

use crate::{dma, paging, pci};

const REG_CAP: u64 = 0x00;
const REG_VS: u64 = 0x08;
const REG_INTMS: u64 = 0x0C;
const REG_CC: u64 = 0x14;
const REG_CSTS: u64 = 0x1C;
const REG_AQA: u64 = 0x24;
const REG_ASQ: u64 = 0x28;
const REG_ACQ: u64 = 0x30;

const QUEUE_DEPTH: usize = 4;
const ADMIN_QUEUE_ID: u16 = 0;
const IO_QUEUE_ID: u16 = 1;
const IO_NSID: u32 = 1;
const WAIT_SPINS: usize = 2_000_000;

// Every queue entry and every one-block payload has to fit the DMA page this
// driver owns; the limits are compile-time facts.
const _: () = assert!(QUEUE_DEPTH * protocol::SQE_BYTES <= dma::PAGE_BYTES);
const _: () = assert!(QUEUE_DEPTH * protocol::CQE_BYTES <= dma::PAGE_BYTES);
const _: () = assert!(512 <= dma::PAGE_BYTES);

/// Commands refused because a queue offset or a length did not fit the DMA page.
static REFUSED: AtomicU64 = AtomicU64::new(0);

#[repr(align(4096))]
struct DmaPage([u8; 4096]);

static mut ASQ: DmaPage = DmaPage([0; 4096]);
static mut ACQ: DmaPage = DmaPage([0; 4096]);
static mut IDENTIFY: DmaPage = DmaPage([0; 4096]);
static mut IO_SQ: DmaPage = DmaPage([0; 4096]);
static mut IO_CQ: DmaPage = DmaPage([0; 4096]);
static mut INFO: Info = Info::EMPTY;

static ADMIN_TAIL: AtomicU16 = AtomicU16::new(0);
static ADMIN_HEAD: AtomicU16 = AtomicU16::new(0);
static ADMIN_PHASE: AtomicBool = AtomicBool::new(true);
static IO_TAIL: AtomicU16 = AtomicU16::new(0);
static IO_HEAD: AtomicU16 = AtomicU16::new(0);
static IO_PHASE: AtomicBool = AtomicBool::new(true);

#[derive(Clone, Copy)]
pub struct Info {
    pub found: bool,
    pub initialized: bool,
    pub bar: u64,
    pub version: u32,
    pub cap: u64,
    pub max_queue: u32,
    pub dstrd: u8,
    pub model: [u8; 40],
    pub serial: [u8; 20],
    pub namespace_size: u64,
    pub lba_size: u32,
    pub read_ok: bool,
    pub read_bytes: u32,
    pub first_bytes: [u8; 8],
    pub status: u16,
    pub read_status: u16,
    pub error: &'static str,
}

impl Info {
    const EMPTY: Info = Info {
        found: false,
        initialized: false,
        bar: 0,
        version: 0,
        cap: 0,
        max_queue: 0,
        dstrd: 0,
        model: [0; 40],
        serial: [0; 20],
        namespace_size: 0,
        lba_size: 0,
        read_ok: false,
        read_bytes: 0,
        first_bytes: [0; 8],
        status: 0,
        read_status: 0,
        error: "not initialised",
    };
}

pub fn info() -> Info {
    unsafe { INFO }
}

/// (admin depth, I/O depth, I/O queue id). The current driver creates one
/// queue pair; the value is descriptive, not an asynchronous submission API.
pub fn queue_depths() -> (u32, u32, u32) {
    (QUEUE_DEPTH as u32, QUEUE_DEPTH as u32, IO_QUEUE_ID as u32)
}

fn store(report: Info) -> Info {
    unsafe { INFO = report };
    report
}

fn mmio_read32(base: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((base + offset) as *const u32) }
}

fn mmio_write32(base: u64, offset: u64, value: u32) {
    unsafe { ptr::write_volatile((base + offset) as *mut u32, value) }
}

fn mmio_read64(base: u64, offset: u64) -> u64 {
    let low = mmio_read32(base, offset) as u64;
    let high = mmio_read32(base, offset + 4) as u64;
    low | (high << 32)
}

fn mmio_write64(base: u64, offset: u64, value: u64) {
    mmio_write32(base, offset, value as u32);
    mmio_write32(base, offset + 4, (value >> 32) as u32);
}

fn page_address(page: *const DmaPage) -> u64 {
    page as *const u8 as u64
}

fn clear_page(address: u64) {
    unsafe { ptr::write_bytes(address as *mut u8, 0, dma::PAGE_BYTES) }
}

fn read32(address: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((address + offset) as *const u32) }
}

fn find_controller() -> Option<pci::Device> {
    for index in 0..pci::info().devices {
        let Some(device) = pci::device(index) else {
            break;
        };
        if device.class == 0x01
            && device.subclass == 0x08
            && device.prog_if == 0x02
            && !device.bar_io[0]
            && device.bars[0] != 0
        {
            return Some(device);
        }
    }
    None
}

fn reset_queue_state() {
    ADMIN_TAIL.store(0, Ordering::Relaxed);
    ADMIN_HEAD.store(0, Ordering::Relaxed);
    ADMIN_PHASE.store(true, Ordering::Relaxed);
    IO_TAIL.store(0, Ordering::Relaxed);
    IO_HEAD.store(0, Ordering::Relaxed);
    IO_PHASE.store(true, Ordering::Relaxed);
}

/// Wait for CSTS.RDY to match `want_ready`. Bounded; returns `Timeout` when
/// the spin budget expires and `ControllerFatal` on CSTS.CFS.
fn wait_ready(bar: u64, want_ready: bool) -> Result<(), Error> {
    for _ in 0..WAIT_SPINS {
        let csts = mmio_read32(bar, REG_CSTS);
        if csts & protocol::CSTS_CFS != 0 {
            return Err(Error::ControllerFatal);
        }
        if (csts & protocol::CSTS_RDY != 0) == want_ready {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    Err(Error::Timeout)
}

fn reset_and_enable(report: &mut Info) -> Result<(), Error> {
    let cap = mmio_read64(report.bar, REG_CAP);
    report.cap = cap;
    report.version = mmio_read32(report.bar, REG_VS);
    report.max_queue = (cap & 0xFFFF) as u32 + 1;
    report.dstrd = ((cap >> 32) & 0xF) as u8;
    if ((cap >> 37) & 0x7F) == 0 {
        report.error = "NVMe controller has no NVM command set";
        return Err(Error::NotReady);
    }
    if report.max_queue < QUEUE_DEPTH as u32 {
        report.error = "NVMe queue depth is too small";
        return Err(Error::NotReady);
    }

    // Mask all interrupt sources; this driver polls completions.
    mmio_write32(report.bar, REG_INTMS, 0xFFFF_FFFF);
    let cc = mmio_read32(report.bar, REG_CC);
    if cc & protocol::CC_EN != 0 {
        mmio_write32(report.bar, REG_CC, cc & !protocol::CC_EN);
        wait_ready(report.bar, false)?;
    }

    let admin = page_address(ptr::addr_of!(ASQ));
    let completion = page_address(ptr::addr_of!(ACQ));
    clear_page(admin);
    clear_page(completion);
    let aqa = (QUEUE_DEPTH as u32 - 1) | ((QUEUE_DEPTH as u32 - 1) << 16);
    mmio_write32(report.bar, REG_AQA, aqa);
    mmio_write64(report.bar, REG_ASQ, admin);
    mmio_write64(report.bar, REG_ACQ, completion);
    let cc = protocol::CC_EN
        | protocol::CC_MPS_4K
        | protocol::CC_IOSQES_64
        | protocol::CC_IOCQES_16;
    mmio_write32(report.bar, REG_CC, cc);
    wait_ready(report.bar, true)?;
    reset_queue_state();
    Ok(())
}

/// Write one 64-byte admin submission entry, ring the admin SQ0 tail doorbell,
/// and poll the admin CQ0 completion with a bounded spin budget.
fn admin_submit(bar: u64, dstrd: u8, entry: [u8; protocol::SQE_BYTES]) -> Result<(), Error> {
    let sq = page_address(ptr::addr_of!(ASQ));
    let cq = page_address(ptr::addr_of!(ACQ));
    let tail = ADMIN_TAIL.load(Ordering::Relaxed) as usize;
    if tail >= QUEUE_DEPTH {
        return Err(Error::NotReady);
    }
    let dest = sq + (tail * protocol::SQE_BYTES) as u64;
    unsafe { ptr::copy_nonoverlapping(entry.as_ptr(), dest as *mut u8, protocol::SQE_BYTES) };
    fence(Ordering::SeqCst);
    let next_tail = (tail + 1) % QUEUE_DEPTH;
    ADMIN_TAIL.store(next_tail as u16, Ordering::Relaxed);
    mmio_write32(bar, protocol::sq_doorbell(ADMIN_QUEUE_ID, dstrd), next_tail as u32);

    let mut cursor = protocol::QueueCursor {
        index: ADMIN_HEAD.load(Ordering::Relaxed) as usize,
        phase: ADMIN_PHASE.load(Ordering::Relaxed),
    };
    for _ in 0..WAIT_SPINS {
        let dw3 = read32(cq + (cursor.index * protocol::CQE_BYTES) as u64, 12);
        if let Some(done) = protocol::decode_cqe(dw3, cursor.phase) {
            cursor.advance(QUEUE_DEPTH);
            ADMIN_HEAD.store(cursor.index as u16, Ordering::Relaxed);
            ADMIN_PHASE.store(cursor.phase, Ordering::Relaxed);
            mmio_write32(
                bar,
                protocol::cq_doorbell(ADMIN_QUEUE_ID, dstrd),
                cursor.index as u32,
            );
            return done.status;
        }
        core::hint::spin_loop();
    }
    Err(Error::Timeout)
}

fn admin_cid() -> u16 {
    ADMIN_TAIL.load(Ordering::Relaxed).wrapping_add(1)
}

fn identify(report: &mut Info) -> Result<(), Error> {
    let buffer = page_address(ptr::addr_of!(IDENTIFY));
    clear_page(buffer);
    let entry = protocol::identify_controller_sqe(admin_cid(), buffer);
    admin_submit(report.bar, report.dstrd, entry)?;
    let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, protocol::IDENTIFY_BYTES) };
    let identity = protocol::decode_controller(data)?;
    report.model = identity.model;
    report.serial = identity.serial;

    clear_page(buffer);
    let entry = protocol::identify_namespace_sqe(admin_cid(), IO_NSID, buffer);
    admin_submit(report.bar, report.dstrd, entry)?;
    let data = unsafe { core::slice::from_raw_parts(buffer as *const u8, protocol::IDENTIFY_BYTES) };
    let namespace = protocol::decode_namespace(data)?;
    report.namespace_size = namespace.blocks;
    report.lba_size = namespace.lba_size;
    Ok(())
}

fn create_io_queues(report: &mut Info) -> Result<(), Error> {
    // One I/O queue pair. The Number of Queues value is zero-based, so 0 asks
    // for one submission and one completion queue.
    let entry = protocol::set_features_num_queues_sqe(admin_cid());
    admin_submit(report.bar, report.dstrd, entry)?;

    let cq = page_address(ptr::addr_of!(IO_CQ));
    clear_page(cq);
    let entry = protocol::create_io_cq_sqe(
        admin_cid(),
        IO_QUEUE_ID,
        QUEUE_DEPTH as u16,
        cq,
    );
    admin_submit(report.bar, report.dstrd, entry)?;

    let sq = page_address(ptr::addr_of!(IO_SQ));
    clear_page(sq);
    let entry = protocol::create_io_sq_sqe(
        admin_cid(),
        IO_QUEUE_ID,
        QUEUE_DEPTH as u16,
        IO_QUEUE_ID,
        sq,
    );
    admin_submit(report.bar, report.dstrd, entry)?;
    IO_TAIL.store(0, Ordering::Relaxed);
    IO_HEAD.store(0, Ordering::Relaxed);
    IO_PHASE.store(true, Ordering::Relaxed);
    Ok(())
}

/// Submit one 64-byte I/O entry on queue pair 1 and poll its completion.
fn io_submit(report: &Info, entry: [u8; protocol::SQE_BYTES]) -> Result<(), Error> {
    let sq = page_address(ptr::addr_of!(IO_SQ));
    let cq = page_address(ptr::addr_of!(IO_CQ));
    let tail = IO_TAIL.load(Ordering::Relaxed) as usize;
    if tail >= QUEUE_DEPTH || report.lba_size as usize > dma::PAGE_BYTES {
        REFUSED.fetch_add(1, Ordering::Relaxed);
        crate::kprintln!(
            "[nvme] refused     queue entry or LBA size exceeds one DMA page | refused {}",
            REFUSED.load(Ordering::Relaxed)
        );
        return Err(if report.lba_size as usize > dma::PAGE_BYTES {
            Error::UnsupportedLbaFormat
        } else {
            Error::NotReady
        });
    }
    let dest = sq + (tail * protocol::SQE_BYTES) as u64;
    unsafe { ptr::copy_nonoverlapping(entry.as_ptr(), dest as *mut u8, protocol::SQE_BYTES) };
    fence(Ordering::SeqCst);
    let next_tail = (tail + 1) % QUEUE_DEPTH;
    IO_TAIL.store(next_tail as u16, Ordering::Relaxed);
    mmio_write32(
        report.bar,
        protocol::sq_doorbell(IO_QUEUE_ID, report.dstrd),
        next_tail as u32,
    );

    let mut cursor = protocol::QueueCursor {
        index: IO_HEAD.load(Ordering::Relaxed) as usize,
        phase: IO_PHASE.load(Ordering::Relaxed),
    };
    for _ in 0..WAIT_SPINS {
        let dw3 = read32(cq + (cursor.index * protocol::CQE_BYTES) as u64, 12);
        if let Some(done) = protocol::decode_cqe(dw3, cursor.phase) {
            cursor.advance(QUEUE_DEPTH);
            IO_HEAD.store(cursor.index as u16, Ordering::Relaxed);
            IO_PHASE.store(cursor.phase, Ordering::Relaxed);
            mmio_write32(
                report.bar,
                protocol::cq_doorbell(IO_QUEUE_ID, report.dstrd),
                cursor.index as u32,
            );
            return done.status;
        }
        core::hint::spin_loop();
    }
    Err(Error::Timeout)
}

fn io_cid() -> u16 {
    IO_TAIL.load(Ordering::Relaxed).wrapping_add(1)
}

fn io_execute(report: &Info, opcode: u8, lba: u64, data: u64) -> Result<(), Error> {
    let cid = io_cid();
    let entry = match opcode {
        protocol::IO_OP_READ => protocol::io_read_sqe(cid, IO_NSID, lba, data),
        protocol::IO_OP_WRITE => protocol::io_write_sqe(cid, IO_NSID, lba, data),
        _ => protocol::io_flush_sqe(cid, IO_NSID),
    };
    io_submit(report, entry)
}

fn block_ready() -> Result<Info, Error> {
    let report = info();
    if !report.found {
        return Err(Error::NotFound);
    }
    if !report.initialized {
        return Err(Error::NotReady);
    }
    if report.namespace_size == 0 {
        return Err(Error::NamespaceMissing);
    }
    if report.lba_size != 512 {
        return Err(Error::UnsupportedLbaFormat);
    }
    Ok(report)
}

fn read_lba0(report: &mut Info) -> Result<(), Error> {
    if report.namespace_size == 0 {
        return Err(Error::NamespaceMissing);
    }
    if report.lba_size as usize > dma::PAGE_BYTES {
        REFUSED.fetch_add(1, Ordering::Relaxed);
        return Err(Error::UnsupportedLbaFormat);
    }
    let mut buffer = dma::Buffer::acquire().ok_or(Error::DmaUnavailable)?;
    buffer.zero();
    let result = io_execute(report, protocol::IO_OP_READ, 0, buffer.address());
    if let Err(error) = result {
        report.read_status = error.controller_status().unwrap_or(0);
        return Err(error);
    }
    report.read_status = 0;
    report.read_bytes = report.lba_size;
    report.first_bytes
        .copy_from_slice(&buffer.as_slice()[0..8]);
    report.read_ok = true;
    Ok(())
}

/// Read one 512-byte sector through the I/O queue. Typed errors are reported
/// to callers; [`read_sector`] keeps the boolean block-layer adapter.
pub fn read_block(lba: u64, out: &mut [u8; 512]) -> Result<(), Error> {
    let report = block_ready()?;
    protocol::check_lba(lba, report.namespace_size)?;
    let mut buffer = dma::Buffer::acquire().ok_or(Error::DmaUnavailable)?;
    buffer.zero();
    io_execute(&report, protocol::IO_OP_READ, lba, buffer.address())?;
    out.copy_from_slice(&buffer.as_slice()[0..512]);
    Ok(())
}

/// Write one 512-byte sector through the I/O queue. Call [`flush`] before
/// treating the write as durable.
pub fn write_block(lba: u64, input: &[u8; 512]) -> Result<(), Error> {
    let report = block_ready()?;
    protocol::check_lba(lba, report.namespace_size)?;
    let mut buffer = dma::Buffer::acquire().ok_or(Error::DmaUnavailable)?;
    buffer.zero();
    buffer.as_mut_slice()[0..512].copy_from_slice(input);
    let data = buffer.address();
    fence(Ordering::SeqCst);
    io_execute(&report, protocol::IO_OP_WRITE, lba, data)
}

/// Flush the NVMe volatile write cache (NVM Flush command).
pub fn flush() -> Result<(), Error> {
    let report = block_ready()?;
    io_execute(&report, protocol::IO_OP_FLUSH, 0, 0)
}

/// Read one 512-byte sector through the I/O queue.
pub fn read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    read_block(lba, out).is_ok()
}

/// Write one 512-byte sector through the I/O queue. The caller must invoke
/// `flush_cache` before treating the write as durable.
pub fn write_sector(lba: u64, input: &[u8; 512]) -> bool {
    write_block(lba, input).is_ok()
}

/// Flush the NVMe volatile write cache (NVM Flush command).
pub fn flush_cache() -> bool {
    flush().is_ok()
}

/// Commands refused because a queue offset or a length did not fit the DMA page.
pub fn rejected() -> u64 {
    REFUSED.load(Ordering::Relaxed)
}

#[derive(Clone, Copy)]
pub struct WriteReport {
    pub ok: bool,
    pub write_status: u16,
    pub flush_status: u16,
    pub read_status: u16,
    pub mismatches: usize,
    pub error: &'static str,
}

fn status_of(result: &Result<(), Error>) -> u16 {
    match result {
        Ok(()) => 0,
        Err(error) => error.controller_status().unwrap_or(0),
    }
}

/// Destructive, explicit NVMe write/readback self-test on LBA 1. It is only
/// called by the shell's `nvme write` command, never during boot.
pub fn write_test() -> WriteReport {
    let mut outcome = WriteReport {
        ok: false,
        write_status: 0,
        flush_status: 0,
        read_status: 0,
        mismatches: 0,
        error: "NVMe block device unavailable",
    };
    let report = match block_ready() {
        Ok(report) => report,
        Err(error) => {
            outcome.error = error.as_str();
            return outcome;
        }
    };
    if report.namespace_size < 2 {
        outcome.error = "NVMe namespace has no free test block";
        return outcome;
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        outcome.error = "NVMe write: DMA pool exhausted";
        return outcome;
    };
    buffer.zero();
    let pattern = b"ANGEL-BLOCK-WRITE";
    for index in 0..512usize {
        buffer.as_mut_slice()[index] = if index < pattern.len() {
            pattern[index]
        } else {
            (index as u8) ^ 0xA5
        };
    }
    let data = buffer.address();
    fence(Ordering::SeqCst);

    let write = io_execute(&report, protocol::IO_OP_WRITE, 1, data);
    outcome.write_status = status_of(&write);
    if let Err(error) = write {
        outcome.error = match error {
            Error::Timeout => "NVMe write timed out",
            Error::ControllerError { .. } => "NVMe write was rejected",
            _ => error.as_str(),
        };
        return outcome;
    }

    let flush = io_execute(&report, protocol::IO_OP_FLUSH, 0, 0);
    outcome.flush_status = status_of(&flush);
    if let Err(error) = flush {
        outcome.error = match error {
            Error::Timeout => "NVMe flush timed out",
            Error::ControllerError { .. } => "NVMe flush was rejected",
            _ => error.as_str(),
        };
        return outcome;
    }

    buffer.zero();
    let read = io_execute(&report, protocol::IO_OP_READ, 1, data);
    outcome.read_status = status_of(&read);
    if let Err(error) = read {
        outcome.error = match error {
            Error::Timeout => "NVMe readback timed out",
            Error::ControllerError { .. } => "NVMe readback was rejected",
            _ => error.as_str(),
        };
        return outcome;
    }
    for index in 0..512usize {
        let value = if index < pattern.len() {
            pattern[index]
        } else {
            (index as u8) ^ 0xA5
        };
        if buffer.as_slice()[index] != value {
            outcome.mismatches += 1;
        }
    }
    outcome.ok = outcome.mismatches == 0;
    outcome.error = if outcome.ok { "ok" } else { "NVMe readback mismatch" };
    outcome
}

/// Discover and bring up the first NVMe controller. A missing controller is not
/// a boot failure; the report records it for the shell/manager.
pub fn init() -> Info {
    let mut report = Info {
        error: "",
        ..Info::EMPTY
    };
    let Some(device) = find_controller() else {
        report.error = Error::NotFound.as_str();
        return store(report);
    };
    report.found = true;
    report.bar = device.bars[0];
    if !paging::map_mmio(report.bar, 0x4000) {
        report.error = "NVMe BAR0 mapping failed";
        return store(report);
    }
    let result = reset_and_enable(&mut report)
        .and_then(|_| identify(&mut report))
        .and_then(|_| create_io_queues(&mut report))
        .and_then(|_| read_lba0(&mut report));
    if let Err(error) = result {
        if let Some(status) = error.controller_status() {
            report.status = status;
        }
        if report.error.is_empty() {
            report.error = error.as_str();
        }
        return store(report);
    }
    report.initialized = true;
    report.error = "ok";
    store(report)
}
