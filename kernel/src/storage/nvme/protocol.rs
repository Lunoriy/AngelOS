//! Pure NVMe protocol logic shared by the kernel driver and host unit tests.
//!
//! This module contains no MMIO, no allocation and no kernel calls. It packs
//! submission queue entries, decodes completion queue entries and maps NVMe
//! status fields to typed driver errors. `tests/nvme_logic.rs` compiles this
//! same file on the host.

pub const SQE_BYTES: usize = 64;
pub const CQE_BYTES: usize = 16;
pub const IDENTIFY_BYTES: usize = 4096;

/// Controller Configuration bits used by this driver.
pub const CC_EN: u32 = 1 << 0;
/// Memory Page Size = 0 means 4 KiB, the page size this kernel uses.
pub const CC_MPS_4K: u32 = 0 << 7;
/// I/O Submission Queue Entry Size = 6 means 2^6 = 64 bytes.
pub const CC_IOSQES_64: u32 = 6 << 16;
/// I/O Completion Queue Entry Size = 4 means 2^4 = 16 bytes.
pub const CC_IOCQES_16: u32 = 4 << 20;

/// Controller Status bits.
pub const CSTS_RDY: u32 = 1 << 0;
pub const CSTS_CFS: u32 = 1 << 1;

/// Admin command opcodes.
pub const ADMIN_OP_CREATE_SQ: u8 = 0x01;
pub const ADMIN_OP_CREATE_CQ: u8 = 0x05;
pub const ADMIN_OP_IDENTIFY: u8 = 0x06;
pub const ADMIN_OP_SET_FEATURES: u8 = 0x09;

/// Identify CNS values.
pub const CNS_NAMESPACE: u32 = 0x00;
pub const CNS_CONTROLLER: u32 = 0x01;

/// Set Features feature identifier for Number of Queues.
pub const FEATURE_NUM_QUEUES: u8 = 0x07;

/// NVM I/O command opcodes.
pub const IO_OP_FLUSH: u8 = 0x00;
pub const IO_OP_WRITE: u8 = 0x01;
pub const IO_OP_READ: u8 = 0x02;

/// Status Code Type values.
pub const SCT_GENERIC: u8 = 0x0;
pub const SCT_COMMAND_SPECIFIC: u8 = 0x1;
pub const SCT_MEDIA: u8 = 0x2;
/// Generic status code: Invalid Opcode.
pub const SC_INVALID_OPCODE: u8 = 0x01;
/// Generic status code: Invalid Namespace or Format.
pub const SC_INVALID_NAMESPACE: u8 = 0x0B;
/// Command-specific status code: LBA Out of Range.
pub const SC_LBA_OUT_OF_RANGE: u8 = 0x80;

/// Do Not Retry bit inside the 15-bit status field.
pub const STATUS_DNR: u16 = 1 << 14;

/// Typed driver error. Every command path returns one of these; no path panics
/// and no wait loop is unbounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// No PCI function with class/subclass/prog-if 01/08/02 was found.
    NotFound,
    /// The controller exists but is not ready for this request.
    NotReady,
    /// A bounded poll loop expired before the controller completed.
    Timeout,
    /// The controller completed the command with a non-zero status field.
    /// `status` is the raw 15-bit completion status field (SC, SCT, M, DNR).
    ControllerError { status: u16 },
    /// Controller Status reported a fatal controller error (CSTS.CFS).
    ControllerFatal,
    /// Identify reported no namespace, or the controller rejected namespace 1.
    NamespaceMissing,
    /// The requested LBA is outside the namespace.
    OutOfRange,
    /// No free page in the kernel DMA pool.
    DmaUnavailable,
    /// The namespace LBA size is outside the supported 512..=4096 range.
    UnsupportedLbaFormat,
    /// A buffer was too small for the fixed NVMe structure.
    InvalidBuffer,
}

impl Error {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "no NVMe controller in PCI scan",
            Self::NotReady => "NVMe controller not ready",
            Self::Timeout => "NVMe command timed out",
            Self::ControllerError { .. } => "NVMe controller returned an error status",
            Self::ControllerFatal => "NVMe controller reported a fatal status",
            Self::NamespaceMissing => "NVMe namespace missing or empty",
            Self::OutOfRange => "LBA outside the NVMe namespace",
            Self::DmaUnavailable => "no free DMA page",
            Self::UnsupportedLbaFormat => "NVMe namespace has an unsupported LBA size",
            Self::InvalidBuffer => "NVMe buffer too small for the structure",
        }
    }

    /// The raw completion status field when this error came from a controller
    /// completion entry.
    pub const fn controller_status(self) -> Option<u16> {
        match self {
            Self::ControllerError { status } => Some(status),
            _ => None,
        }
    }
}

/// Status Code (bits 7:0 of the 15-bit status field).
pub const fn status_code(status: u16) -> u8 {
    (status & 0xFF) as u8
}

/// Status Code Type (bits 10:8 of the 15-bit status field).
pub const fn status_type(status: u16) -> u8 {
    ((status >> 8) & 0x7) as u8
}

/// Do Not Retry flag (bit 14 of the 15-bit status field).
pub const fn status_dnr(status: u16) -> bool {
    status & STATUS_DNR != 0
}

/// Map a completion status field to `Ok` or a typed error. A non-zero status
/// keeps its raw value in [`Error::ControllerError`]; Invalid Namespace or
/// Format becomes [`Error::NamespaceMissing`].
pub fn decode_status(status: u16) -> Result<(), Error> {
    if status == 0 {
        Ok(())
    } else if status_type(status) == SCT_GENERIC && status_code(status) == SC_INVALID_NAMESPACE {
        Err(Error::NamespaceMissing)
    } else {
        Err(Error::ControllerError { status })
    }
}

fn write_u32(entry: &mut [u8; SQE_BYTES], offset: usize, value: u32) {
    entry[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(entry: &mut [u8; SQE_BYTES], offset: usize, value: u64) {
    entry[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

/// 64-byte Admin Submission Queue Entry. Layout: DW0 opcode+CID, DW1 NSID,
/// PRP1 at byte 24, CDW10 at byte 40, CDW11 at byte 44.
pub fn admin_sqe(
    opcode: u8,
    cid: u16,
    nsid: u32,
    prp1: u64,
    cdw10: u32,
    cdw11: u32,
) -> [u8; SQE_BYTES] {
    let mut entry = [0u8; SQE_BYTES];
    write_u32(&mut entry, 0, opcode as u32 | ((cid as u32) << 16));
    write_u32(&mut entry, 4, nsid);
    write_u64(&mut entry, 24, prp1);
    write_u32(&mut entry, 40, cdw10);
    write_u32(&mut entry, 44, cdw11);
    entry
}

/// Identify Controller (CNS = 1, NSID = 0).
pub fn identify_controller_sqe(cid: u16, prp1: u64) -> [u8; SQE_BYTES] {
    admin_sqe(
        ADMIN_OP_IDENTIFY,
        cid,
        0,
        prp1,
        CNS_CONTROLLER,
        0,
    )
}

/// Identify Namespace (CNS = 0, NSID = namespace id).
pub fn identify_namespace_sqe(cid: u16, nsid: u32, prp1: u64) -> [u8; SQE_BYTES] {
    admin_sqe(
        ADMIN_OP_IDENTIFY,
        cid,
        nsid,
        prp1,
        CNS_NAMESPACE,
        0,
    )
}

/// Set Features (Number of Queues), requesting one submission and one
/// completion queue (zero-based value 0 in both CDW11 fields).
pub fn set_features_num_queues_sqe(cid: u16) -> [u8; SQE_BYTES] {
    admin_sqe(
        ADMIN_OP_SET_FEATURES,
        cid,
        0,
        0,
        FEATURE_NUM_QUEUES as u32,
        0,
    )
}

/// Create I/O Completion Queue. CDW10 = QID | ((depth - 1) << 16),
/// CDW11 = PC (1) with IEN = 0 because this driver polls.
pub fn create_io_cq_sqe(cid: u16, qid: u16, depth: u16, prp1: u64) -> [u8; SQE_BYTES] {
    let qsize = depth.saturating_sub(1) as u32;
    let cdw10 = qid as u32 | (qsize << 16);
    admin_sqe(ADMIN_OP_CREATE_CQ, cid, 0, prp1, cdw10, 1)
}

/// Create I/O Submission Queue. CDW10 = QID | ((depth - 1) << 16),
/// CDW11 = PC (1) | (CQID << 16).
pub fn create_io_sq_sqe(
    cid: u16,
    qid: u16,
    depth: u16,
    cqid: u16,
    prp1: u64,
) -> [u8; SQE_BYTES] {
    let qsize = depth.saturating_sub(1) as u32;
    let cdw10 = qid as u32 | (qsize << 16);
    let cdw11 = 1 | ((cqid as u32) << 16);
    admin_sqe(ADMIN_OP_CREATE_SQ, cid, 0, prp1, cdw10, cdw11)
}

/// 64-byte NVM I/O Submission Queue Entry. Layout: DW0 opcode+CID, DW1 NSID,
/// PRP1 at byte 24, SLBA low/high at bytes 40/44, NLB at byte 48 (zero means
/// one logical block).
pub fn io_command_sqe(
    opcode: u8,
    cid: u16,
    nsid: u32,
    lba: u64,
    prp1: u64,
) -> [u8; SQE_BYTES] {
    let mut entry = [0u8; SQE_BYTES];
    write_u32(&mut entry, 0, opcode as u32 | ((cid as u32) << 16));
    write_u32(&mut entry, 4, nsid);
    write_u64(&mut entry, 24, prp1);
    write_u32(&mut entry, 40, lba as u32);
    write_u32(&mut entry, 44, (lba >> 32) as u32);
    write_u32(&mut entry, 48, 0);
    entry
}

pub fn io_read_sqe(cid: u16, nsid: u32, lba: u64, prp1: u64) -> [u8; SQE_BYTES] {
    io_command_sqe(IO_OP_READ, cid, nsid, lba, prp1)
}

pub fn io_write_sqe(cid: u16, nsid: u32, lba: u64, prp1: u64) -> [u8; SQE_BYTES] {
    io_command_sqe(IO_OP_WRITE, cid, nsid, lba, prp1)
}

pub fn io_flush_sqe(cid: u16, nsid: u32) -> [u8; SQE_BYTES] {
    io_command_sqe(IO_OP_FLUSH, cid, nsid, 0, 0)
}

/// Phase Tag from DW3 of a Completion Queue Entry.
pub const fn completion_phase(dw3: u32) -> bool {
    dw3 & (1 << 16) != 0
}

/// Raw 15-bit Status Field from DW3 of a Completion Queue Entry.
pub const fn completion_status(dw3: u32) -> u16 {
    ((dw3 >> 17) & 0x7FFF) as u16
}

/// Command Identifier from DW3 of a Completion Queue Entry.
pub const fn completion_cid(dw3: u32) -> u16 {
    (dw3 & 0xFFFF) as u16
}

/// Decoded completion entry when the phase tag matches the expected phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Completion {
    pub cid: u16,
    pub phase: bool,
    pub status: Result<(), Error>,
}

/// Decode DW3 of a completion entry. Returns `None` while the phase tag still
/// belongs to the previous queue pass; otherwise returns the CID and mapped
/// status.
pub fn decode_cqe(dw3: u32, expected_phase: bool) -> Option<Completion> {
    let phase = completion_phase(dw3);
    if phase != expected_phase {
        return None;
    }
    Some(Completion {
        cid: completion_cid(dw3),
        phase,
        status: decode_status(completion_status(dw3)),
    })
}

/// Completion queue consumer cursor: entry index plus the phase tag expected
/// for the current queue pass. A wrap flips the expected phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueCursor {
    pub index: usize,
    pub phase: bool,
}

impl QueueCursor {
    pub const fn new() -> Self {
        Self {
            index: 0,
            phase: true,
        }
    }

    pub fn advance(&mut self, depth: usize) {
        if depth == 0 {
            return;
        }
        self.index += 1;
        if self.index >= depth {
            self.index = 0;
            self.phase = !self.phase;
        }
    }
}

impl Default for QueueCursor {
    fn default() -> Self {
        Self::new()
    }
}

/// Doorbell base offset in BAR0.
pub const DOORBELL_BASE: u64 = 0x1000;

/// Doorbell stride in bytes: 4 << CAP.DSTRD.
pub const fn doorbell_stride(dstrd: u8) -> u64 {
    4u64 << dstrd
}

/// Submission Queue y doorbell: 0x1000 + (2y * stride).
pub const fn sq_doorbell(queue_id: u16, dstrd: u8) -> u64 {
    DOORBELL_BASE + (2 * queue_id as u64) * doorbell_stride(dstrd)
}

/// Completion Queue y doorbell: 0x1000 + ((2y + 1) * stride).
pub const fn cq_doorbell(queue_id: u16, dstrd: u8) -> u64 {
    DOORBELL_BASE + (2 * queue_id as u64 + 1) * doorbell_stride(dstrd)
}

/// Whether `lba` is inside a namespace with `blocks` logical blocks.
pub fn check_lba(lba: u64, blocks: u64) -> Result<(), Error> {
    if lba >= blocks {
        Err(Error::OutOfRange)
    } else {
        Ok(())
    }
}

fn read_u32_le(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_u64_le(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ])
}

pub struct ControllerIdentity {
    pub model: [u8; 40],
    pub serial: [u8; 20],
}

/// Extract the model (byte 24, 40 bytes) and serial (byte 4, 20 bytes) fields
/// from Identify Controller data.
pub fn decode_controller(data: &[u8]) -> Result<ControllerIdentity, Error> {
    if data.len() < 64 {
        return Err(Error::InvalidBuffer);
    }
    let mut model = [0u8; 40];
    model.copy_from_slice(&data[24..64]);
    let mut serial = [0u8; 20];
    serial.copy_from_slice(&data[4..24]);
    Ok(ControllerIdentity { model, serial })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceInfo {
    pub blocks: u64,
    pub lba_size: u32,
}

/// Extract NSZE (byte 0, 64-bit), FLBAS (byte 26, low 4 bits) and LBADS (bits
/// 16..23 of the selected LBA Format at byte 128) from Identify Namespace data.
pub fn decode_namespace(data: &[u8]) -> Result<NamespaceInfo, Error> {
    if data.len() < IDENTIFY_BYTES {
        return Err(Error::InvalidBuffer);
    }
    let blocks = read_u64_le(data, 0);
    if blocks == 0 {
        return Err(Error::NamespaceMissing);
    }
    let flbas = (data[26] & 0x0F) as usize;
    let offset = 128 + flbas * 4;
    let format = read_u32_le(data, offset);
    let lbads = ((format >> 16) & 0xFF) as u32;
    if !(9..=12).contains(&lbads) {
        return Err(Error::UnsupportedLbaFormat);
    }
    Ok(NamespaceInfo {
        blocks,
        lba_size: 1u32 << lbads,
    })
}
