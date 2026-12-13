//! ANGEL NVMe — controller/namespace bring-up and 512-byte block I/O.
//!
//! This is deliberately bounded: one admin queue pair, one I/O queue pair and
//! synchronous 512-byte read/write/flush commands. Interrupts are masked and
//! every completion is polled. It does not implement multiple namespaces, PRP
//! lists, MSI-X, NCQ-like queue management or a request queue.

use core::ptr;
use core::sync::atomic::{fence, AtomicU64, Ordering};

use crate::{dma, paging, pci};

const REG_CAP: u64 = 0x00;
const REG_VS: u64 = 0x08;
const REG_INTMS: u64 = 0x0C;
const REG_CC: u64 = 0x14;
const REG_CSTS: u64 = 0x1C;
const REG_AQA: u64 = 0x24;
const REG_ASQ: u64 = 0x28;
const REG_ACQ: u64 = 0x30;
const DOORBELL_SQ0: u64 = 0x1000;
const DOORBELL_CQ0: u64 = 0x1004;

const CC_ENABLE: u32 = 1 << 0;
const CC_IOSQES: u32 = 6 << 16; // 64-byte submission entries
const CC_IOCQES: u32 = 4 << 20; // 16-byte completion entries
const CSTS_RDY: u32 = 1 << 0;
const CSTS_CFS: u32 = 1 << 1;

const ADMIN_IDENTIFY: u8 = 0x06;
const ADMIN_SET_FEATURES: u8 = 0x09;
const ADMIN_CREATE_CQ: u8 = 0x05;
const ADMIN_CREATE_SQ: u8 = 0x01;
const IO_FLUSH: u8 = 0x00;
const IO_WRITE: u8 = 0x01;
const IO_READ: u8 = 0x02;
const FEATURE_NUM_QUEUES: u32 = 0x07;
const QUEUE_DEPTH: usize = 4;

// Every queue entry and every one-block payload has to fit the DMA page this
// driver owns; both limits are compile-time facts, so a future change to the
// queue depth or the sector size fails the build instead of the device.
const _: () = assert!(QUEUE_DEPTH * 64 <= dma::PAGE_BYTES);
const _: () = assert!(QUEUE_DEPTH * 16 <= dma::PAGE_BYTES);
const _: () = assert!(512 <= dma::PAGE_BYTES);

/// Commands refused because a queue offset or a length did not fit the DMA page.
static REFUSED: AtomicU64 = AtomicU64::new(0);

#[repr(align(4096))]
struct DmaPage([u8; 4096]);

static mut ASQ: DmaPage = DmaPage([0; 4096]);
static mut ACQ: DmaPage = DmaPage([0; 4096]);
static mut IDENTIFY: DmaPage = DmaPage([0; 4096]);
static mut NAMESPACE: DmaPage = DmaPage([0; 4096]);
static mut IO_SQ: DmaPage = DmaPage([0; 4096]);
static mut IO_CQ: DmaPage = DmaPage([0; 4096]);
static mut INFO: Info = Info::EMPTY;
static mut ADMIN_TAIL: usize = 0;
static mut ADMIN_HEAD: usize = 0;
static mut ADMIN_PHASE: bool = true;
static mut IO_TAIL: usize = 0;
static mut IO_HEAD: usize = 0;
static mut IO_PHASE: bool = true;
static mut DOORBELL_STRIDE: u64 = 4;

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
    (
        QUEUE_DEPTH as u32,
        QUEUE_DEPTH as u32,
        1,
    )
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
    low | high << 32
}

fn mmio_write64(base: u64, offset: u64, value: u64) {
    mmio_write32(base, offset, value as u32);
    mmio_write32(base, offset + 4, (value >> 32) as u32);
}

fn page_address(page: *const DmaPage) -> u64 {
    page as *const u8 as u64
}

fn clear_page(address: u64) {
    unsafe { ptr::write_bytes(address as *mut u8, 0, 4096) };
}

fn read8(address: u64, offset: u64) -> u8 {
    unsafe { ptr::read_volatile((address + offset) as *const u8) }
}

fn read32(address: u64, offset: u64) -> u32 {
    unsafe { ptr::read_volatile((address + offset) as *const u32) }
}

fn read64(address: u64, offset: u64) -> u64 {
    let low = read32(address, offset) as u64;
    let high = read32(address, offset + 4) as u64;
    low | high << 32
}

fn write32(address: u64, offset: u64, value: u32) {
    unsafe { ptr::write_volatile((address + offset) as *mut u32, value) };
}

fn write64(address: u64, offset: u64, value: u64) {
    write32(address, offset, value as u32);
    write32(address, offset + 4, (value >> 32) as u32);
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

fn wait_ready(bar: u64, want_ready: bool) -> bool {
    for _ in 0..10_000_000 {
        let csts = mmio_read32(bar, REG_CSTS);
        if csts & CSTS_CFS != 0 {
            return false;
        }
        if (csts & CSTS_RDY != 0) == want_ready {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn reset_and_enable(report: &mut Info) -> bool {
    let cap = mmio_read64(report.bar, REG_CAP);
    report.cap = cap;
    report.version = mmio_read32(report.bar, REG_VS);
    report.max_queue = (cap & 0xFFFF) as u32 + 1;
    report.dstrd = ((cap >> 32) & 0xF) as u8;
    unsafe { DOORBELL_STRIDE = 4u64 << report.dstrd };
    if ((cap >> 37) & 0x7F) == 0 {
        report.error = "NVMe controller has no NVM command set";
        return false;
    }
    if report.max_queue < QUEUE_DEPTH as u32 {
        report.error = "NVMe queue depth is too small";
        return false;
    }

    // Mask all interrupt sources; this driver polls completions.
    mmio_write32(report.bar, REG_INTMS, 0xFFFF_FFFF);
    let cc = mmio_read32(report.bar, REG_CC);
    if cc & CC_ENABLE != 0 {
        mmio_write32(report.bar, REG_CC, cc & !CC_ENABLE);
        if !wait_ready(report.bar, false) {
            report.error = "NVMe controller did not stop";
            return false;
        }
    }

    let admin = page_address(ptr::addr_of!(ASQ));
    let completion = page_address(ptr::addr_of!(ACQ));
    clear_page(admin);
    clear_page(completion);
    mmio_write32(report.bar, REG_AQA, (QUEUE_DEPTH as u32 - 1) | ((QUEUE_DEPTH as u32 - 1) << 16));
    mmio_write64(report.bar, REG_ASQ, admin);
    mmio_write64(report.bar, REG_ACQ, completion);
    let cc = CC_ENABLE | CC_IOSQES | CC_IOCQES;
    mmio_write32(report.bar, REG_CC, cc);
    if !wait_ready(report.bar, true) {
        report.error = "NVMe controller did not become ready";
        return false;
    }
    unsafe {
        ADMIN_TAIL = 0;
        ADMIN_HEAD = 0;
        ADMIN_PHASE = true;
        IO_TAIL = 0;
        IO_HEAD = 0;
        IO_PHASE = true;
    }
    true
}

fn next_admin(head: usize) -> (usize, bool) {
    let next = (head + 1) % QUEUE_DEPTH;
    (next, next == 0)
}

/// Submit one 64-byte admin command and poll its completion. Returns the NVMe
/// status field (0 means success); `None` means timeout or a malformed phase.
fn admin_command(bar: u64, opcode: u8, nsid: u32, cdw10: u32, cdw11: u32, data: u64) -> Option<u16> {
    let sq = page_address(ptr::addr_of!(ASQ));
    let cq = page_address(ptr::addr_of!(ACQ));
    let tail = unsafe { ADMIN_TAIL };
    let index = tail % QUEUE_DEPTH;
    let cid = (tail as u16).wrapping_add(1);
    let entry = sq + (index * 64) as u64;
    unsafe { ptr::write_bytes(entry as *mut u8, 0, 64) };
    write32(entry, 0, opcode as u32 | ((cid as u32) << 16));
    write32(entry, 4, nsid);
    write64(entry, 24, data);
    write32(entry, 40, cdw10);
    write32(entry, 44, cdw11);
    fence(Ordering::SeqCst);
    let new_tail = (tail + 1) % QUEUE_DEPTH;
    unsafe { ADMIN_TAIL = new_tail };
    mmio_write32(bar, DOORBELL_SQ0, new_tail as u32);

    for _ in 0..10_000_000 {
        let head = unsafe { ADMIN_HEAD };
        let complete = cq + (head * 16) as u64;
        let dw3 = read32(complete, 12);
        let phase = dw3 & (1 << 16) != 0;
        if phase != unsafe { ADMIN_PHASE } {
            core::hint::spin_loop();
            continue;
        }
        let status = ((dw3 >> 17) & 0x7FFF) as u16;
        let (next, wrap) = next_admin(head);
        unsafe {
            ADMIN_HEAD = next;
            if wrap {
                ADMIN_PHASE = !ADMIN_PHASE;
            }
        }
        mmio_write32(bar, DOORBELL_CQ0, next as u32);
        return Some(status);
    }
    None
}

fn create_io_queues(report: &mut Info) -> bool {
    // One I/O queue pair. The controller may allocate at least one queue even
    // when the 0-based request is zero.
    let Some(status) = admin_command(report.bar, ADMIN_SET_FEATURES, 0, FEATURE_NUM_QUEUES, 0, 0) else {
        report.error = "NVMe Set Features (Number of Queues) timed out";
        return false;
    };
    if status != 0 {
        report.status = status;
        report.error = "NVMe Set Features (Number of Queues) was rejected";
        return false;
    }

    let cq = page_address(ptr::addr_of!(IO_CQ));
    clear_page(cq);
    let cdw10 = 1 | (((QUEUE_DEPTH as u32) - 1) << 16);
    let Some(status) = admin_command(report.bar, ADMIN_CREATE_CQ, 0, cdw10, 1, cq) else {
        report.error = "NVMe Create I/O CQ timed out";
        return false;
    };
    if status != 0 {
        report.status = status;
        report.error = "NVMe Create I/O CQ was rejected";
        return false;
    }

    let sq = page_address(ptr::addr_of!(IO_SQ));
    clear_page(sq);
    let cdw11 = 1 | (1 << 16); // PC=1, CQID=1
    let Some(status) = admin_command(report.bar, ADMIN_CREATE_SQ, 0, cdw10, cdw11, sq) else {
        report.error = "NVMe Create I/O SQ timed out";
        return false;
    };
    if status != 0 {
        report.status = status;
        report.error = "NVMe Create I/O SQ was rejected";
        return false;
    }
    unsafe {
        IO_TAIL = 0;
        IO_HEAD = 0;
        IO_PHASE = true;
    }
    true
}

fn identify(report: &mut Info) -> bool {
    let controller = page_address(ptr::addr_of!(IDENTIFY));
    clear_page(controller);
    let Some(status) = admin_command(report.bar, ADMIN_IDENTIFY, 0, 0x01, 0, controller) else {
        report.error = "NVMe Identify Controller timed out";
        return false;
    };
    if status != 0 {
        report.status = status;
        report.error = "NVMe Identify Controller was rejected";
        return false;
    }
    for index in 0..40 {
        report.model[index] = read8(controller, 24 + index as u64);
    }
    for index in 0..20 {
        report.serial[index] = read8(controller, 4 + index as u64);
    }

    let namespace = page_address(ptr::addr_of!(NAMESPACE));
    clear_page(namespace);
    let Some(status) = admin_command(report.bar, ADMIN_IDENTIFY, 1, 0x00, 0, namespace) else {
        report.error = "NVMe Identify Namespace timed out";
        return false;
    };
    if status != 0 {
        report.status = status;
        report.error = "NVMe Identify Namespace was rejected";
        return false;
    }
    report.namespace_size = read64(namespace, 0);
    let flbas = read8(namespace, 26) & 0x0F;
    let format = read32(namespace, 128 + (flbas as u64) * 4);
    let lbads = ((format >> 16) & 0xFF) as u32;
    if lbads < 9 || lbads > 12 {
        report.error = "NVMe namespace has an unsupported LBA size";
        return false;
    }
    report.lba_size = 1u32 << lbads;
    if report.namespace_size == 0 {
        report.error = "NVMe namespace has zero blocks";
        return false;
    }
    true
}

/// Submit one NVM I/O command on queue pair 1 and poll its completion.
/// `data` is 0 for Flush; otherwise it must point at a page-aligned buffer.
fn io_command(report: &mut Info, opcode: u8, lba: u64, data: u64) -> Option<u16> {
    let sq = page_address(ptr::addr_of!(IO_SQ));
    let cq = page_address(ptr::addr_of!(IO_CQ));
    let index = unsafe { IO_TAIL } % QUEUE_DEPTH;
    // A submission or completion entry must stay inside its page, and one NVM
    // command moves exactly `lba_size` bytes, which must fit the leased page.
    // A request above either bound is counted and refused, never programmed.
    if (index + 1) * 64 > dma::PAGE_BYTES
        || (index + 1) * 16 > dma::PAGE_BYTES
        || report.lba_size as usize > dma::PAGE_BYTES
    {
        let refused = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
        crate::kprintln!(
            "[nvme] refused     queue entry or LBA size exceeds one DMA page | refused {}",
            refused
        );
        return None;
    }
    let cid = (unsafe { IO_TAIL } as u16).wrapping_add(1);
    let entry = sq + (index * 64) as u64;
    unsafe { ptr::write_bytes(entry as *mut u8, 0, 64) };
    write32(entry, 0, opcode as u32 | ((cid as u32) << 16));
    write32(entry, 4, 1); // NSID
    write64(entry, 24, data);
    write32(entry, 40, lba as u32); // LBA low
    write32(entry, 44, (lba >> 32) as u32); // LBA high
    write32(entry, 48, 0); // NLB is zero-based: 0 means one block (lba_size bytes)
    fence(Ordering::SeqCst);
    let tail = (unsafe { IO_TAIL } + 1) % QUEUE_DEPTH;
    unsafe { IO_TAIL = tail };
    // Doorbell layout: SQy = 1000h + (2y * stride), CQy = 1004h +
    // (2y * stride). I/O queue ID 1 therefore starts at 2 * stride.
    let stride = unsafe { DOORBELL_STRIDE } * 2;
    mmio_write32(report.bar, DOORBELL_SQ0 + stride, tail as u32);

    for _ in 0..10_000_000 {
        let head = unsafe { IO_HEAD };
        let complete = cq + (head * 16) as u64;
        let dw3 = read32(complete, 12);
        let phase = dw3 & (1 << 16) != 0;
        if phase != unsafe { IO_PHASE } {
            core::hint::spin_loop();
            continue;
        }
        let status = ((dw3 >> 17) & 0x7FFF) as u16;
        let next = (head + 1) % QUEUE_DEPTH;
        unsafe {
            IO_HEAD = next;
            if next == 0 {
                IO_PHASE = !IO_PHASE;
            }
        }
        mmio_write32(report.bar, DOORBELL_CQ0 + stride, next as u32);
        return Some(status);
    }
    None
}

fn read_lba0(report: &mut Info) -> bool {
    let Some(mut buffer) = dma::Buffer::acquire() else {
        report.error = "NVMe LBA 0 read: DMA pool exhausted";
        return false;
    };
    buffer.zero();
    let data = buffer.address();
    let Some(status) = io_command(report, IO_READ, 0, data) else {
        report.error = "NVMe Read LBA 0 timed out";
        return false;
    };
    report.read_status = status;
    if status != 0 {
        report.error = "NVMe Read LBA 0 was rejected";
        return false;
    }
    report.read_bytes = report.lba_size;
    report.first_bytes.copy_from_slice(&buffer.as_slice()[0..8]);
    report.read_ok = true;
    true
}

fn block_ready() -> Option<Info> {
    let report = info();
    if !report.initialized || report.lba_size != 512 || report.namespace_size < 2 {
        return None;
    }
    Some(report)
}

/// Read one 512-byte sector through the I/O queue. This is synchronous and
/// uses the same static DMA page as the bring-up read.
pub fn read_sector(lba: u64, out: &mut [u8; 512]) -> bool {
    let Some(mut report) = block_ready() else {
        return false;
    };
    if lba >= report.namespace_size {
        return false;
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return false;
    };
    buffer.zero();
    let data = buffer.address();
    let Some(status) = io_command(&mut report, IO_READ, lba, data) else {
        return false;
    };
    if status != 0 {
        return false;
    }
    out.copy_from_slice(&buffer.as_slice()[0..512]);
    true
}

/// Write one 512-byte sector through the I/O queue. The caller must invoke
/// `flush_cache` before treating the write as durable.
pub fn write_sector(lba: u64, input: &[u8; 512]) -> bool {
    let Some(mut report) = block_ready() else {
        return false;
    };
    if lba >= report.namespace_size {
        return false;
    }
    let Some(mut buffer) = dma::Buffer::acquire() else {
        return false;
    };
    buffer.zero();
    buffer.as_mut_slice()[0..512].copy_from_slice(input);
    let data = buffer.address();
    fence(Ordering::SeqCst);
    let Some(status) = io_command(&mut report, IO_WRITE, lba, data) else {
        return false;
    };
    status == 0
}

/// Commands refused because a queue offset or a length did not fit the DMA page.
pub fn rejected() -> u64 {
    REFUSED.load(Ordering::Relaxed)
}

/// Flush the NVMe volatile write cache (NVM Flush command).
pub fn flush_cache() -> bool {
    let Some(mut report) = block_ready() else {
        return false;
    };
    match io_command(&mut report, IO_FLUSH, 0, 0) {
        Some(status) => status == 0,
        None => false,
    }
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
    let Some(mut report) = block_ready() else {
        return outcome;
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
    let Some(status) = io_command(&mut report, IO_WRITE, 1, data) else {
        outcome.error = "NVMe write timed out";
        return outcome;
    };
    outcome.write_status = status;
    if status != 0 {
        outcome.error = "NVMe write was rejected";
        return outcome;
    }
    let Some(status) = io_command(&mut report, IO_FLUSH, 0, 0) else {
        outcome.error = "NVMe flush timed out";
        return outcome;
    };
    outcome.flush_status = status;
    if status != 0 {
        outcome.error = "NVMe flush was rejected";
        return outcome;
    }
    buffer.zero();
    let Some(status) = io_command(&mut report, IO_READ, 1, data) else {
        outcome.error = "NVMe readback timed out";
        return outcome;
    };
    outcome.read_status = status;
    if status != 0 {
        outcome.error = "NVMe readback was rejected";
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
        report.error = "no NVMe controller in PCI scan";
        return store(report);
    };
    report.found = true;
    report.bar = device.bars[0];
    if !paging::map_mmio(report.bar, 0x4000) {
        report.error = "NVMe BAR0 mapping failed";
        return store(report);
    }
    if !reset_and_enable(&mut report) {
        return store(report);
    }
    if !identify(&mut report) {
        return store(report);
    }
    if !create_io_queues(&mut report) {
        return store(report);
    }
    if !read_lba0(&mut report) {
        return store(report);
    }
    report.initialized = true;
    report.error = "ok";
    store(report)
}
